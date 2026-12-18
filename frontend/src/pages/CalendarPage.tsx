import React, { useCallback, useEffect, useMemo, useState } from 'react';
import {
  AlertTriangle,
  Calendar as CalendarIcon,
  ChevronLeft,
  ChevronRight,
  Download,
  FileSpreadsheet,
  FolderPlus,
  List,
  Loader2,
  Plus,
  Search,
  Settings2,
  SlidersHorizontal,
  X,
} from 'lucide-react';
import { BulkCsvModal } from '../components/BulkCsvModal';
import { ChannelSettingsModal } from '../components/ChannelSettingsModal';
import { ComposerModal } from '../components/ComposerModal';
import { ConnectChannelModal } from '../components/ConnectChannelModal';
import { PlatformBadge } from '../components/PlatformBadge';
import { PostDiagnosticsDrawer } from '../components/PostDiagnosticsDrawer';
import { useAuth } from '../context/AuthContext';
import { useToast } from '../context/ToastContext';
import { api } from '../lib/api';
import { formatShortDateTime, formatTimeOnly, STATE_META } from '../lib/platforms';
import type { Customer, Integration, PostItem, PostState, ProviderCapabilities, Tag } from '../types/api';

type CalView = 'day' | 'week' | 'month' | 'list';

function startOfDay(d: Date): Date {
  const x = new Date(d);
  x.setHours(0, 0, 0, 0);
  return x;
}

function addDays(d: Date, n: number): Date {
  const x = new Date(d);
  x.setDate(x.getDate() + n);
  return x;
}

function startOfWeek(d: Date): Date {
  const x = startOfDay(d);
  const diff = (x.getDay() + 6) % 7; // Monday start
  return addDays(x, -diff);
}

function dateKey(d: Date): string {
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`;
}

export function CalendarPage({
  externalComposeSignal,
  externalComposeContent,
  onClearExternalCompose,
}: {
  externalComposeSignal?: number;
  externalComposeContent?: string;
  onClearExternalCompose?: () => void;
}) {
  const { user, org } = useAuth();
  const { toast } = useToast();

  const [view, setView] = useState<CalView>(() => (typeof window !== 'undefined' && window.innerWidth < 1024 ? 'list' : 'week'));
  const [anchorDate, setAnchorDate] = useState<Date>(() => startOfDay(new Date()));

  const [integrations, setIntegrations] = useState<Integration[]>([]);
  const [customers, setCustomers] = useState<Customer[]>([]);
  const [providers, setProviders] = useState<ProviderCapabilities[]>([]);
  const [tags, setTags] = useState<Tag[]>([]);
  const [posts, setPosts] = useState<PostItem[]>([]);
  const [loading, setLoading] = useState(true);

  // Filters
  const [channelSearch, setChannelSearch] = useState('');
  const [selectedCustomerId, setSelectedCustomerId] = useState<string>('');
  const [selectedIntegrationId, setSelectedIntegrationId] = useState<string>('');
  const [stateFilter, setStateFilter] = useState<string>('ALL');
  const [tagFilter, setTagFilter] = useState<string>('');
  const [postSearch, setPostSearch] = useState('');
  const [mobileChannelsOpen, setMobileChannelsOpen] = useState(false);

  // Modals & Drawers
  const [connectOpen, setConnectOpen] = useState(false);
  const [settingsChannel, setSettingsChannel] = useState<Integration | null>(null);
  const [csvOpen, setCsvOpen] = useState(false);
  const [composerOpen, setComposerOpen] = useState(false);
  const [editingPost, setEditingPost] = useState<PostItem | null>(null);
  const [composerDate, setComposerDate] = useState<Date | null>(null);
  const [composerInitialText, setComposerInitialText] = useState<string | undefined>(undefined);
  const [drawerPostId, setDrawerPostId] = useState<string | null>(null);
  const [newFolderOpen, setNewFolderOpen] = useState(false);
  const [newFolderName, setNewFolderName] = useState('');
  const [draggedPostId, setDraggedPostId] = useState<string | null>(null);
  const [dragOverKey, setDragOverKey] = useState<string | null>(null);

  useEffect(() => {
    if (externalComposeSignal && externalComposeSignal > 0) {
      setEditingPost(null);
      setComposerDate(null);
      setComposerInitialText(externalComposeContent);
      setComposerOpen(true);
      onClearExternalCompose?.();
    }
  }, [externalComposeSignal, externalComposeContent, onClearExternalCompose]);

  // Compute date range for API query
  const range = useMemo(() => {
    if (view === 'day') {
      const s = startOfDay(anchorDate);
      return { start: s, end: addDays(s, 1) };
    }
    if (view === 'week') {
      const s = startOfWeek(anchorDate);
      return { start: s, end: addDays(s, 7) };
    }
    if (view === 'month') {
      const first = new Date(anchorDate.getFullYear(), anchorDate.getMonth(), 1);
      const gridStart = startOfWeek(first);
      return { start: gridStart, end: addDays(gridStart, 42) };
    }
    // list view: 60-day window centered around anchor
    return { start: addDays(anchorDate, -14), end: addDays(anchorDate, 60) };
  }, [view, anchorDate]);

  const loadMetadata = useCallback(async () => {
    const [chRes, custRes, provRes, tagRes] = await Promise.allSettled([
      api.listIntegrations(),
      api.listCustomers(),
      api.listProviders(),
      api.listTags(),
    ]);
    if (chRes.status === 'fulfilled') setIntegrations(Array.isArray(chRes.value.integrations) ? chRes.value.integrations : []);
    if (custRes.status === 'fulfilled') setCustomers(Array.isArray(custRes.value.customers) ? custRes.value.customers : []);
    if (provRes.status === 'fulfilled') setProviders(Array.isArray(provRes.value.providers) ? provRes.value.providers : []);
    if (tagRes.status === 'fulfilled') setTags(Array.isArray(tagRes.value.tags) ? tagRes.value.tags : []);
  }, []);

  const loadPosts = useCallback(async () => {
    setLoading(true);
    try {
      const useFullList = stateFilter !== 'ALL' || postSearch.trim().length > 0;
      const res = useFullList
        ? await api.listPosts({
            start: range.start.toISOString(),
            end: range.end.toISOString(),
            state: stateFilter !== 'ALL' ? stateFilter : undefined,
            integration_id: selectedIntegrationId || undefined,
            customer_id: selectedCustomerId || undefined,
            tag_id: tagFilter || undefined,
            search: postSearch.trim() || undefined,
            limit: 300,
          })
        : await api.calendarPosts({
            start: range.start.toISOString(),
            end: range.end.toISOString(),
            integration_id: selectedIntegrationId || undefined,
            customer_id: selectedCustomerId || undefined,
            tag_id: tagFilter || undefined,
          });
      setPosts(Array.isArray(res.posts) ? res.posts : []);
    } catch (e) {
      toast(e instanceof Error ? e.message : 'Failed to load calendar posts', 'error');
    } finally {
      setLoading(false);
    }
  }, [range, stateFilter, postSearch, selectedIntegrationId, selectedCustomerId, tagFilter, toast]);

  useEffect(() => {
    void loadMetadata();
  }, [loadMetadata, org?.id]);

  useEffect(() => {
    void loadPosts();
  }, [loadPosts, org?.id]);

  const integrationMap = useMemo(() => {
    const m = new Map<string, Integration>();
    for (const i of integrations) m.set(i.id, i);
    return m;
  }, [integrations]);

  const filteredChannels = useMemo(() => {
    const q = channelSearch.trim().toLowerCase();
    if (!q) return integrations;
    return integrations.filter(
      (c) =>
        (c.custom_name || c.name).toLowerCase().includes(q) ||
        c.provider_id.toLowerCase().includes(q) ||
        (c.profile_handle || '').toLowerCase().includes(q)
    );
  }, [integrations, channelSearch]);

  const postsByDay = useMemo(() => {
    const map = new Map<string, PostItem[]>();
    for (const p of posts) {
      const key = dateKey(new Date(p.publish_at));
      const arr = map.get(key) || [];
      arr.push(p);
      map.set(key, arr);
    }
    for (const arr of map.values()) {
      arr.sort((a, b) => new Date(a.publish_at).getTime() - new Date(b.publish_at).getTime());
    }
    return map;
  }, [posts]);

  const handleStep = (dir: -1 | 1) => {
    if (view === 'day') setAnchorDate((d) => addDays(d, dir));
    else if (view === 'week') setAnchorDate((d) => addDays(d, dir * 7));
    else if (view === 'month') setAnchorDate((d) => new Date(d.getFullYear(), d.getMonth() + dir, 1));
    else setAnchorDate((d) => addDays(d, dir * 14));
  };

  const handleDropOnDay = async (targetDay: Date, targetHour?: number) => {
    setDragOverKey(null);
    if (!draggedPostId) return;
    const post = posts.find((p) => p.id === draggedPostId);
    setDraggedPostId(null);
    if (!post) return;

    const orig = new Date(post.publish_at);
    const next = new Date(targetDay);
    next.setHours(targetHour !== undefined ? targetHour : orig.getHours(), orig.getMinutes(), 0, 0);

    try {
      await api.reschedulePost(post.id, {
        publish_at: next.toISOString(),
        timezone_name: post.timezone_name || user?.timezone_name || 'UTC',
      });
      toast(`Rescheduled to ${formatShortDateTime(next.toISOString())}`, 'success');
      void loadPosts();
    } catch (e) {
      toast(e instanceof Error ? e.message : 'Reschedule failed', 'error');
    }
  };

  const handleCreateFolder = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!newFolderName.trim()) return;
    try {
      const res = await api.createCustomer({ name: newFolderName.trim() });
      setCustomers((prev) => [...prev, res.customer]);
      setNewFolderName('');
      setNewFolderOpen(false);
      toast(`Client folder "${res.customer.name}" created`, 'success');
    } catch (err) {
      toast(err instanceof Error ? err.message : 'Failed to create folder', 'error');
    }
  };

  const renderPostCard = (p: PostItem, compact = false) => {
    const ch = integrationMap.get(p.integration_id);
    const provId = ch?.provider_id || p.provider_id || 'x';
    const st = STATE_META[p.state as PostState] || STATE_META.DRAFT;
    return (
      <div
        key={p.id}
        draggable={p.state !== 'PUBLISHED' && p.state !== 'PUBLISHING'}
        onDragStart={() => setDraggedPostId(p.id)}
        onDragEnd={() => {
          setDraggedPostId(null);
          setDragOverKey(null);
        }}
        onClick={() => setDrawerPostId(p.id)}
        className={`group cursor-pointer rounded-xl border border-subtle bg-elevated p-2 text-left transition hover:border-brand hover:bg-hover ${
          p.state === 'ERROR' ? 'border-red-500/40' : ''
        }`}
      >
        <div className="flex items-center justify-between gap-1.5">
          <div className="flex min-w-0 items-center gap-1.5">
            <PlatformBadge providerId={provId} size="xs" />
            <span className="truncate text-[10px] font-bold text-muted">{formatTimeOnly(p.publish_at)}</span>
          </div>
          <span
            className={`inline-flex shrink-0 items-center gap-1 rounded-full border px-1.5 py-0.5 text-[9px] font-bold ${st.badgeClass}`}
          >
            <span className={`h-1.5 w-1.5 rounded-full ${st.dotClass}`} />
            {compact ? '' : st.label}
          </span>
        </div>
        <p className={`mt-1 break-words text-xs font-medium text-fg ${compact ? 'line-clamp-2' : 'line-clamp-3'}`}>
          {p.title ? `${p.title} — ` : ''}
          {p.content || '(Media post)'}
        </p>
      </div>
    );
  };

  const renderChannelsSidebarContent = () => {
    const grouped = new Map<string, Integration[]>();
    const unassigned: Integration[] = [];
    for (const ch of filteredChannels) {
      if (ch.customer_id) {
        const arr = grouped.get(ch.customer_id) || [];
        arr.push(ch);
        grouped.set(ch.customer_id, arr);
      } else {
        unassigned.push(ch);
      }
    }

    const renderChannelRow = (ch: Integration) => {
      const selected = selectedIntegrationId === ch.id;
      const isSandbox = Boolean((ch.additional_settings as Record<string, unknown> | null)?.sandbox_demo);
      return (
        <div
          key={ch.id}
          className={`group flex items-center justify-between gap-1.5 rounded-xl px-2 py-1.5 transition ${
            selected ? 'bg-brand-soft text-brand-softText' : 'hover:bg-hover'
          }`}
        >
          <button
            type="button"
            onClick={() => {
              setSelectedIntegrationId((prev) => (prev === ch.id ? '' : ch.id));
              setSelectedCustomerId('');
            }}
            className="flex min-w-0 flex-1 items-center gap-2 text-left"
          >
            <PlatformBadge providerId={ch.provider_id} size="sm" />
            <div className="min-w-0 flex-1">
              <div className="flex items-center gap-1">
                <p className={`truncate text-xs font-semibold ${ch.disabled ? 'line-through opacity-50' : 'text-fg'}`}>
                  {ch.custom_name || ch.name}
                </p>
                {ch.refresh_needed && (
                  <span title="Reconnect / refresh token required">
                    <AlertTriangle className="h-3.5 w-3.5 shrink-0 text-amber-400" />
                  </span>
                )}
              </div>
              <p className="truncate text-[10px] text-muted">
                {isSandbox ? 'Sandbox · ' : ''}
                {ch.profile_handle ? `@${ch.profile_handle}` : ch.provider_id}
              </p>
            </div>
          </button>
          <button
            type="button"
            onClick={() => setSettingsChannel(ch)}
            className="rounded-lg p-1 text-muted opacity-70 hover:bg-panel hover:text-fg group-hover:opacity-100"
            title="Channel settings"
          >
            <Settings2 className="h-3.5 w-3.5" />
          </button>
        </div>
      );
    };

    return (
      <div className="flex h-full flex-col">
        <div className="space-y-2 border-b border-hairline p-3">
          <div className="flex items-center justify-between">
            <span className="text-xs font-bold uppercase tracking-wider text-muted">
              Channels ({integrations.length})
            </span>
            <button
              type="button"
              onClick={() => setNewFolderOpen(true)}
              className="rounded-lg p-1 text-muted hover:bg-hover hover:text-fg"
              title="New Client Folder"
            >
              <FolderPlus className="h-4 w-4" />
            </button>
          </div>
          <div className="relative">
            <Search className="pointer-events-none absolute left-2.5 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-muted" />
            <input
              className="input py-1.5 pl-8 text-xs"
              placeholder="Filter channels..."
              value={channelSearch}
              onChange={(e) => setChannelSearch(e.target.value)}
            />
          </div>
          <button type="button" onClick={() => setConnectOpen(true)} className="btn-primary w-full py-1.5 text-xs">
            <Plus className="h-3.5 w-3.5" /> Add Channel
          </button>
        </div>

        <div className="min-h-0 flex-1 space-y-3 overflow-y-auto p-2.5">
          {(selectedIntegrationId || selectedCustomerId) && (
            <button
              type="button"
              onClick={() => {
                setSelectedIntegrationId('');
                setSelectedCustomerId('');
              }}
              className="flex w-full items-center justify-between rounded-lg bg-elevated px-2.5 py-1.5 text-[11px] font-semibold text-brand-softText"
            >
              <span>Showing filtered channel</span>
              <X className="h-3 w-3" />
            </button>
          )}

          {/* Client Folders */}
          {customers.map((cust) => {
            const list = grouped.get(cust.id) || [];
            const activeFolder = selectedCustomerId === cust.id;
            return (
              <div key={cust.id} className="space-y-1">
                <button
                  type="button"
                  onClick={() => {
                    setSelectedCustomerId((prev) => (prev === cust.id ? '' : cust.id));
                    setSelectedIntegrationId('');
                  }}
                  className={`flex w-full items-center justify-between rounded-lg px-2 py-1 text-[11px] font-bold uppercase tracking-wider ${
                    activeFolder ? 'bg-brand-soft text-brand-softText' : 'text-muted hover:text-fg'
                  }`}
                >
                  <span className="truncate">{cust.name}</span>
                  <span>{list.length}</span>
                </button>
                {list.map(renderChannelRow)}
              </div>
            );
          })}

          {/* Unassigned */}
          {unassigned.length > 0 && (
            <div className="space-y-1">
              {customers.length > 0 && (
                <p className="px-2 py-1 text-[11px] font-bold uppercase tracking-wider text-muted">General</p>
              )}
              {unassigned.map(renderChannelRow)}
            </div>
          )}

          {integrations.length === 0 && (
            <div className="rounded-xl border border-dashed border-subtle p-4 text-center">
              <p className="text-xs font-semibold text-fg">No channels connected</p>
              <p className="mt-1 text-[11px] text-muted">
                Connect an OAuth/API channel or add a Quick Sandbox channel to start scheduling.
              </p>
            </div>
          )}
        </div>
      </div>
    );
  };

  const rangeLabel = useMemo(() => {
    if (view === 'day') {
      return anchorDate.toLocaleDateString(undefined, { weekday: 'long', month: 'long', day: 'numeric', year: 'numeric' });
    }
    if (view === 'week') {
      const s = startOfWeek(anchorDate);
      const e = addDays(s, 6);
      return `${s.toLocaleDateString(undefined, { month: 'short', day: 'numeric' })} – ${e.toLocaleDateString(undefined, { month: 'short', day: 'numeric', year: 'numeric' })}`;
    }
    if (view === 'month') {
      return anchorDate.toLocaleDateString(undefined, { month: 'long', year: 'numeric' });
    }
    return 'Upcoming & Recent Agenda';
  }, [view, anchorDate]);

  const weekDays = useMemo(() => {
    const s = startOfWeek(anchorDate);
    return Array.from({ length: 7 }, (_, i) => addDays(s, i));
  }, [anchorDate]);

  const monthDays = useMemo(() => {
    const first = new Date(anchorDate.getFullYear(), anchorDate.getMonth(), 1);
    const gridStart = startOfWeek(first);
    return Array.from({ length: 42 }, (_, i) => addDays(gridStart, i));
  }, [anchorDate]);

  const todayKey = dateKey(new Date());

  return (
    <div className="flex h-full min-h-0">
      {/* Desktop Channels Sidebar */}
      <aside className="hidden w-64 shrink-0 border-r border-hairline bg-panel lg:block">
        {renderChannelsSidebarContent()}
      </aside>

      {/* Mobile Channels Slide-over */}
      {mobileChannelsOpen && (
        <div className="fixed inset-0 z-40 flex lg:hidden">
          <div className="fixed inset-0 bg-black/60" onClick={() => setMobileChannelsOpen(false)} />
          <div className="relative z-10 w-72 max-w-[85vw] border-r border-subtle bg-panel">
            {renderChannelsSidebarContent()}
          </div>
        </div>
      )}

      {/* Main Calendar Canvas */}
      <div className="flex min-w-0 flex-1 flex-col">
        {/* Calendar Toolbar */}
        <div className="flex flex-wrap items-center justify-between gap-2 border-b border-hairline px-3 py-3 lg:px-5">
          {/* Left: Nav & Date Label */}
          <div className="flex flex-wrap items-center gap-2">
            <button
              type="button"
              onClick={() => setMobileChannelsOpen(true)}
              className="btn-secondary px-2.5 py-1.5 text-xs lg:hidden"
            >
              <SlidersHorizontal className="h-3.5 w-3.5" /> Channels
            </button>
            <div className="inline-flex items-center rounded-lg border border-subtle bg-elevated p-0.5">
              <button type="button" onClick={() => handleStep(-1)} className="rounded p-1.5 text-muted hover:bg-hover hover:text-fg">
                <ChevronLeft className="h-4 w-4" />
              </button>
              <button
                type="button"
                onClick={() => setAnchorDate(startOfDay(new Date()))}
                className="px-2.5 py-1 text-xs font-semibold text-fg hover:text-brand-softText"
              >
                Today
              </button>
              <button type="button" onClick={() => handleStep(1)} className="rounded p-1.5 text-muted hover:bg-hover hover:text-fg">
                <ChevronRight className="h-4 w-4" />
              </button>
            </div>
            <span className="text-sm font-bold text-fg">{rangeLabel}</span>
          </div>

          {/* Right: View Switcher + Actions */}
          <div className="flex flex-wrap items-center gap-1.5">
            <div className="inline-flex rounded-lg border border-subtle bg-elevated p-0.5 text-xs">
              {(['day', 'week', 'month', 'list'] as CalView[]).map((v) => (
                <button
                  key={v}
                  type="button"
                  onClick={() => setView(v)}
                  className={`rounded-md px-2.5 py-1 font-semibold capitalize transition ${
                    view === v ? 'bg-brand text-white' : 'text-muted hover:text-fg'
                  }`}
                >
                  {v}
                </button>
              ))}
            </div>

            <button type="button" onClick={() => setCsvOpen(true)} className="btn-secondary py-1.5 text-xs">
              <FileSpreadsheet className="h-3.5 w-3.5" /> <span className="hidden sm:inline">Bulk CSV</span>
            </button>

            <button
              type="button"
              onClick={() =>
                void api
                  .exportPosts('csv', range.start.toISOString(), range.end.toISOString())
                  .then(() => toast('Exported posts CSV', 'success'))
                  .catch((e) => toast(e instanceof Error ? e.message : 'Export failed', 'error'))
              }
              className="btn-secondary py-1.5 text-xs"
              title="Export CSV"
            >
              <Download className="h-3.5 w-3.5" /> <span className="hidden xl:inline">Export</span>
            </button>

            <button
              type="button"
              onClick={() => {
                setEditingPost(null);
                setComposerDate(null);
                setComposerInitialText(undefined);
                setComposerOpen(true);
              }}
              className="btn-primary py-1.5 text-xs"
            >
              <Plus className="h-3.5 w-3.5" /> Create Post
            </button>
          </div>
        </div>

        {/* Secondary Filter Strip */}
        <div className="flex flex-wrap items-center gap-2 border-b border-hairline bg-elevated/30 px-3 py-2 lg:px-5">
          <div className="relative min-w-[160px] flex-1 max-w-xs">
            <Search className="pointer-events-none absolute left-2.5 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-muted" />
            <input
              className="input py-1 pl-8 text-xs"
              placeholder="Search post copy..."
              value={postSearch}
              onChange={(e) => setPostSearch(e.target.value)}
            />
          </div>
          <select
            className="input w-40 py-1 text-xs"
            value={stateFilter}
            onChange={(e) => setStateFilter(e.target.value)}
          >
            <option value="ALL">All States</option>
            <option value="QUEUE">Scheduled (QUEUE)</option>
            <option value="DRAFT">Draft</option>
            <option value="PENDING_APPROVAL">Pending Approval</option>
            <option value="CHANGES_REQUESTED">Changes Requested</option>
            <option value="PUBLISHED">Published</option>
            <option value="ERROR">Failed (ERROR)</option>
          </select>
          {tags.length > 0 && (
            <select
              className="input w-36 py-1 text-xs"
              value={tagFilter}
              onChange={(e) => setTagFilter(e.target.value)}
            >
              <option value="">All Tags</option>
              {tags.map((t) => (
                <option key={t.id} value={t.id}>
                  #{t.name}
                </option>
              ))}
            </select>
          )}
          <span className="ml-auto text-[11px] text-muted">
            {loading ? 'Refreshing...' : `${posts.length} post${posts.length === 1 ? '' : 's'}`}
          </span>
        </div>

        {/* Calendar Grid Body */}
        <div className="min-h-0 flex-1 overflow-auto p-3 lg:p-4">
          {loading && posts.length === 0 ? (
            <div className="flex h-64 items-center justify-center text-muted">
              <Loader2 className="mr-2 h-5 w-5 animate-spin" /> Loading schedule...
            </div>
          ) : view === 'list' ? (
            /* LIST / AGENDA VIEW (mobile-first default!) */
            <div className="mx-auto max-w-4xl space-y-2.5">
              {posts.length === 0 ? (
                <div className="rounded-2xl border border-dashed border-subtle p-10 text-center">
                  <List className="mx-auto mb-2 h-8 w-8 text-muted" />
                  <p className="text-sm font-bold text-fg">No posts in this date window</p>
                  <p className="mt-1 text-xs text-muted">Create your first post or import a CSV schedule.</p>
                  <button
                    type="button"
                    onClick={() => {
                      setEditingPost(null);
                      setComposerOpen(true);
                    }}
                    className="btn-primary mt-4 text-xs"
                  >
                    <Plus className="h-3.5 w-3.5" /> Create Post
                  </button>
                </div>
              ) : (
                [...posts]
                  .sort((a, b) => new Date(a.publish_at).getTime() - new Date(b.publish_at).getTime())
                  .map((p) => {
                    const ch = integrationMap.get(p.integration_id);
                    const st = STATE_META[p.state as PostState] || STATE_META.DRAFT;
                    return (
                      <div
                        key={p.id}
                        onClick={() => setDrawerPostId(p.id)}
                        className="flex cursor-pointer flex-col gap-2 rounded-xl border border-subtle bg-elevated p-3.5 transition hover:border-brand hover:bg-hover sm:flex-row sm:items-center sm:justify-between"
                      >
                        <div className="flex min-w-0 items-start gap-3">
                          <PlatformBadge providerId={ch?.provider_id || p.provider_id || 'x'} size="md" />
                          <div className="min-w-0 flex-1">
                            <div className="flex flex-wrap items-center gap-2">
                              <span className="text-xs font-bold text-fg">
                                {ch?.custom_name || ch?.name || p.integration_name || 'Channel'}
                              </span>
                              <span className="text-xs text-muted">
                                {formatShortDateTime(p.publish_at, p.timezone_name)}
                              </span>
                            </div>
                            <p className="mt-1 line-clamp-2 text-sm text-fg">
                              {p.title ? `${p.title} — ` : ''}
                              {p.content || '(Media post)'}
                            </p>
                          </div>
                        </div>
                        <span
                          className={`inline-flex shrink-0 items-center gap-1.5 self-start rounded-full border px-2.5 py-1 text-[11px] font-bold sm:self-center ${st.badgeClass}`}
                        >
                          <span className={`h-1.5 w-1.5 rounded-full ${st.dotClass}`} />
                          {st.label}
                        </span>
                      </div>
                    );
                  })
              )}
            </div>
          ) : view === 'day' ? (
            /* DAY VIEW */
            <div className="mx-auto max-w-4xl space-y-2">
              {Array.from({ length: 18 }, (_, idx) => idx + 6).map((hour) => {
                const key = `day-${hour}`;
                const dayPosts = (postsByDay.get(dateKey(anchorDate)) || []).filter(
                  (p) => new Date(p.publish_at).getHours() === hour
                );
                return (
                  <div
                    key={hour}
                    onDragOver={(e) => {
                      e.preventDefault();
                      setDragOverKey(key);
                    }}
                    onDragLeave={() => setDragOverKey(null)}
                    onDrop={() => void handleDropOnDay(anchorDate, hour)}
                    className={`flex min-h-[64px] gap-3 rounded-xl border p-2.5 transition ${
                      dragOverKey === key ? 'border-brand bg-brand-soft/30' : 'border-subtle bg-panel'
                    }`}
                  >
                    <div className="w-16 shrink-0 text-xs font-bold text-muted">
                      {String(hour).padStart(2, '0')}:00
                    </div>
                    <div className="grid flex-1 grid-cols-1 gap-2 sm:grid-cols-2">
                      {dayPosts.map((p) => renderPostCard(p))}
                      {dayPosts.length === 0 && (
                        <button
                          type="button"
                          onClick={() => {
                            const d = new Date(anchorDate);
                            d.setHours(hour, 0, 0, 0);
                            setEditingPost(null);
                            setComposerDate(d);
                            setComposerOpen(true);
                          }}
                          className="flex items-center gap-1 rounded-lg border border-dashed border-transparent px-2 py-1 text-[11px] text-muted opacity-0 transition hover:border-subtle hover:opacity-100"
                        >
                          <Plus className="h-3 w-3" /> Schedule at {String(hour).padStart(2, '0')}:00
                        </button>
                      )}
                    </div>
                  </div>
                );
              })}
            </div>
          ) : view === 'week' ? (
            /* WEEK VIEW (7-column drag-drop grid) */
            <div className="grid min-w-[760px] grid-cols-7 gap-2">
              {weekDays.map((day) => {
                const dk = dateKey(day);
                const isToday = dk === todayKey;
                const isPast = day < startOfDay(new Date());
                const dayPosts = postsByDay.get(dk) || [];
                return (
                  <div
                    key={dk}
                    onDragOver={(e) => {
                      e.preventDefault();
                      setDragOverKey(dk);
                    }}
                    onDragLeave={() => setDragOverKey(null)}
                    onDrop={() => void handleDropOnDay(day)}
                    className={`flex min-h-[460px] flex-col rounded-xl border transition ${
                      dragOverKey === dk
                        ? 'border-brand bg-brand-soft/20'
                        : isToday
                          ? 'border-brand/60 bg-panel'
                          : isPast
                            ? 'repeated-strip border-subtle bg-panel/60'
                            : 'border-subtle bg-panel'
                    }`}
                  >
                    <div className="flex items-center justify-between border-b border-hairline px-2.5 py-2">
                      <div>
                        <p className="text-[10px] font-bold uppercase text-muted">
                          {day.toLocaleDateString(undefined, { weekday: 'short' })}
                        </p>
                        <p className={`text-sm font-bold ${isToday ? 'text-brand-softText' : 'text-fg'}`}>
                          {day.getDate()}
                        </p>
                      </div>
                      <button
                        type="button"
                        onClick={() => {
                          const d = new Date(day);
                          d.setHours(10, 0, 0, 0);
                          setEditingPost(null);
                          setComposerDate(d);
                          setComposerOpen(true);
                        }}
                        className="rounded-lg p-1 text-muted hover:bg-hover hover:text-fg"
                        title="Schedule on this day"
                      >
                        <Plus className="h-3.5 w-3.5" />
                      </button>
                    </div>
                    <div className="flex-1 space-y-2 p-2">
                      {dayPosts.map((p) => renderPostCard(p, true))}
                    </div>
                  </div>
                );
              })}
            </div>
          ) : (
            /* MONTH VIEW */
            <div className="min-w-[760px]">
              <div className="mb-1.5 grid grid-cols-7 gap-1.5 text-center text-[11px] font-bold uppercase text-muted">
                {['Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat', 'Sun'].map((d) => (
                  <div key={d}>{d}</div>
                ))}
              </div>
              <div className="grid grid-cols-7 gap-1.5">
                {monthDays.map((day) => {
                  const dk = dateKey(day);
                  const isCurrentMonth = day.getMonth() === anchorDate.getMonth();
                  const isToday = dk === todayKey;
                  const dayPosts = postsByDay.get(dk) || [];
                  return (
                    <div
                      key={dk}
                      onDragOver={(e) => {
                        e.preventDefault();
                        setDragOverKey(dk);
                      }}
                      onDragLeave={() => setDragOverKey(null)}
                      onDrop={() => void handleDropOnDay(day)}
                      className={`min-h-[115px] rounded-xl border p-1.5 transition ${
                        dragOverKey === dk
                          ? 'border-brand bg-brand-soft/20'
                          : isToday
                            ? 'border-brand/60 bg-panel'
                            : 'border-subtle bg-panel'
                      } ${!isCurrentMonth ? 'opacity-45' : ''}`}
                    >
                      <div className="mb-1 flex items-center justify-between px-1">
                        <span className={`text-xs font-bold ${isToday ? 'text-brand-softText' : 'text-fg'}`}>
                          {day.getDate()}
                        </span>
                        <button
                          type="button"
                          onClick={() => {
                            const d = new Date(day);
                            d.setHours(10, 0, 0, 0);
                            setEditingPost(null);
                            setComposerDate(d);
                            setComposerOpen(true);
                          }}
                          className="rounded p-0.5 text-muted hover:bg-hover hover:text-fg"
                        >
                          <Plus className="h-3 w-3" />
                        </button>
                      </div>
                      <div className="space-y-1">
                        {dayPosts.slice(0, 3).map((p) => renderPostCard(p, true))}
                        {dayPosts.length > 3 && (
                          <button
                            type="button"
                            onClick={() => {
                              setAnchorDate(day);
                              setView('day');
                            }}
                            className="w-full rounded bg-elevated py-0.5 text-center text-[10px] font-semibold text-brand-softText"
                          >
                            +{dayPosts.length - 3} more
                          </button>
                        )}
                      </div>
                    </div>
                  );
                })}
              </div>
            </div>
          )}
        </div>
      </div>

      {/* Modals & Drawers */}
      <ConnectChannelModal
        open={connectOpen}
        onClose={() => setConnectOpen(false)}
        onConnected={(ch) => setIntegrations((prev) => [...prev.filter((i) => i.id !== ch.id), ch])}
      />

      <ChannelSettingsModal
        integration={settingsChannel}
        customers={customers}
        onClose={() => setSettingsChannel(null)}
        onUpdated={(u) => setIntegrations((prev) => prev.map((x) => (x.id === u.id ? u : x)))}
        onDeleted={(id) => {
          setIntegrations((prev) => prev.filter((x) => x.id !== id));
          if (selectedIntegrationId === id) setSelectedIntegrationId('');
          void loadPosts();
        }}
      />

      <BulkCsvModal
        open={csvOpen}
        integrations={integrations}
        onClose={() => setCsvOpen(false)}
        onImported={() => void loadPosts()}
      />

      <ComposerModal
        open={composerOpen}
        integrations={integrations}
        providers={providers}
        initialPost={editingPost}
        initialDate={composerDate}
        initialContent={composerInitialText}
        onClose={() => setComposerOpen(false)}
        onSaved={() => void loadPosts()}
      />

      <PostDiagnosticsDrawer
        postId={drawerPostId}
        integrations={integrations}
        onClose={() => setDrawerPostId(null)}
        onEdit={(p) => {
          setDrawerPostId(null);
          setEditingPost(p);
          setComposerOpen(true);
        }}
        onChanged={() => void loadPosts()}
      />

      {/* New Client Folder Modal */}
      {newFolderOpen && (
        <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/60 p-4">
          <form onSubmit={handleCreateFolder} className="w-full max-w-sm rounded-modal border border-subtle bg-panel p-5 shadow-2xl">
            <h3 className="text-base font-bold text-fg">New Client / Brand Folder</h3>
            <p className="mt-1 text-xs text-muted">Group channels by client for clean agency workspaces & RBAC.</p>
            <input
              className="input mt-3"
              placeholder="Client Name (e.g. Acme Corp)"
              value={newFolderName}
              onChange={(e) => setNewFolderName(e.target.value)}
              required
              autoFocus
            />
            <div className="mt-4 flex justify-end gap-2">
              <button type="button" onClick={() => setNewFolderOpen(false)} className="btn-ghost text-xs">
                Cancel
              </button>
              <button type="submit" className="btn-primary text-xs">
                Create Folder
              </button>
            </div>
          </form>
        </div>
      )}
    </div>
  );
}
