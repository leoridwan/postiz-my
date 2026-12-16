import React, { useCallback, useEffect, useState } from 'react';
import {
  CheckCircle2,
  Copy,
  Link2,
  Loader2,
  Share2,
  Trash2,
  XCircle,
} from 'lucide-react';
import { PlatformBadge } from '../components/PlatformBadge';
import { useAuth } from '../context/AuthContext';
import { useToast } from '../context/ToastContext';
import { api } from '../lib/api';
import { formatShortDateTime, STATE_META } from '../lib/platforms';
import type { Integration, PostItem, ReviewLink } from '../types/api';

export function ApprovalsPage() {
  const { org } = useAuth();
  const { toast } = useToast();
  const [posts, setPosts] = useState<PostItem[]>([]);
  const [integrations, setIntegrations] = useState<Integration[]>([]);
  const [links, setLinks] = useState<ReviewLink[]>([]);
  const [notes, setNotes] = useState<Record<string, string>>({});
  const [loading, setLoading] = useState(true);
  const [busyId, setBusyId] = useState<string | null>(null);
  const [createdLinkUrl, setCreatedLinkUrl] = useState<string | null>(null);

  const load = useCallback(async () => {
    setLoading(true);
    try {
      const [pendingRes, changesRes, chRes, linksRes] = await Promise.allSettled([
        api.listPosts({ state: 'PENDING_APPROVAL', limit: 100 }),
        api.listPosts({ state: 'CHANGES_REQUESTED', limit: 100 }),
        api.listIntegrations(),
        api.listReviewLinks(),
      ]);
      const merged: PostItem[] = [];
      if (pendingRes.status === 'fulfilled') merged.push(...(pendingRes.value.posts || []));
      if (changesRes.status === 'fulfilled') merged.push(...(changesRes.value.posts || []));
      setPosts(merged);
      if (chRes.status === 'fulfilled') setIntegrations(chRes.value.integrations || []);
      if (linksRes.status === 'fulfilled') setLinks(linksRes.value.links || []);
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    void load();
  }, [load, org?.id]);

  const handleApprove = async (id: string) => {
    setBusyId(id);
    try {
      await api.approvePost(id, notes[id] || undefined);
      toast('Post approved & queued for publishing!', 'success');
      await load();
    } catch (e) {
      toast(e instanceof Error ? e.message : 'Approval failed', 'error');
    } finally {
      setBusyId(null);
    }
  };

  const handleRequestChanges = async (id: string) => {
    const note = (notes[id] || '').trim();
    if (!note) {
      toast('Enter a brief note describing the requested changes', 'warning');
      return;
    }
    setBusyId(id);
    try {
      await api.requestChangesPost(id, note);
      toast('Changes requested', 'info');
      await load();
    } catch (e) {
      toast(e instanceof Error ? e.message : 'Request changes failed', 'error');
    } finally {
      setBusyId(null);
    }
  };

  const handleCreateShareLink = async (scope_type: 'post' | 'calendar', target_id: string) => {
    try {
      const res = await api.createReviewLink({
        scope_type,
        target_id,
        allow_approval: true,
        allow_comments: true,
        expires_in_days: 7,
      });
      const fullUrl = res.url?.startsWith('http') ? res.url : `${window.location.origin}/review/${res.token}`;
      setCreatedLinkUrl(fullUrl);
      await navigator.clipboard?.writeText(fullUrl).catch(() => {});
      toast('Client review link copied to clipboard!', 'success');
      await load();
    } catch (e) {
      toast(e instanceof Error ? e.message : 'Failed to create review link', 'error');
    }
  };

  const handleRevokeLink = async (id: string) => {
    try {
      await api.deleteReviewLink(id);
      setLinks((prev) => prev.filter((l) => l.id !== id));
      toast('Review link revoked', 'success');
    } catch (e) {
      toast(e instanceof Error ? e.message : 'Revoke failed', 'error');
    }
  };

  const chMap = new Map(integrations.map((i) => [i.id, i]));

  return (
    <div className="mx-auto max-w-5xl space-y-6 p-4 lg:p-6">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div>
          <h2 className="text-lg font-bold text-fg">Approval Queue</h2>
          <p className="text-xs text-muted">
            Posts in <code>PENDING_APPROVAL</code> are strictly blocked from publishing until approved.
          </p>
        </div>
        {org && (
          <button
            type="button"
            onClick={() => void handleCreateShareLink('calendar', 'all')}
            className="btn-primary text-xs"
          >
            <Share2 className="h-3.5 w-3.5" /> Create Workspace Calendar Review Link
          </button>
        )}
      </div>

      {createdLinkUrl && (
        <div className="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-brand/40 bg-brand-soft p-3.5 text-xs">
          <div className="min-w-0 flex-1">
            <p className="font-bold text-brand-softText">New Public Client Review Link (7-day expiry)</p>
            <p className="truncate font-mono text-fg">{createdLinkUrl}</p>
          </div>
          <button
            type="button"
            onClick={() => {
              void navigator.clipboard?.writeText(createdLinkUrl);
              toast('Copied URL', 'success');
            }}
            className="btn-secondary text-xs"
          >
            <Copy className="h-3.5 w-3.5" /> Copy
          </button>
        </div>
      )}

      {/* Pending Posts */}
      {loading ? (
        <div className="flex items-center justify-center py-16 text-muted">
          <Loader2 className="mr-2 h-5 w-5 animate-spin" /> Loading approval queue...
        </div>
      ) : posts.length === 0 ? (
        <div className="rounded-2xl border border-dashed border-subtle p-10 text-center">
          <CheckCircle2 className="mx-auto mb-2 h-8 w-8 text-emerald-400" />
          <p className="text-sm font-bold text-fg">All caught up!</p>
          <p className="mt-1 text-xs text-muted">No posts are currently waiting for review or changes.</p>
        </div>
      ) : (
        <div className="space-y-3">
          {posts.map((p) => {
            const ch = chMap.get(p.integration_id);
            const st = STATE_META[p.state] || STATE_META.PENDING_APPROVAL;
            return (
              <div key={p.id} className="rounded-2xl border border-subtle bg-elevated p-4">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <div className="flex items-center gap-2.5">
                    <PlatformBadge providerId={ch?.provider_id || p.provider_id || 'x'} size="sm" />
                    <div>
                      <p className="text-sm font-bold text-fg">{ch?.custom_name || ch?.name || 'Channel'}</p>
                      <p className="text-xs text-muted">Scheduled: {formatShortDateTime(p.publish_at, p.timezone_name)}</p>
                    </div>
                  </div>
                  <div className="flex items-center gap-2">
                    <span className={`rounded-full border px-2.5 py-0.5 text-[11px] font-bold ${st.badgeClass}`}>
                      {st.label}
                    </span>
                    <button
                      type="button"
                      onClick={() => void handleCreateShareLink('post', p.id)}
                      className="btn-ghost px-2 py-1 text-xs"
                      title="Share with external client"
                    >
                      <Share2 className="h-3.5 w-3.5" /> Share
                    </button>
                  </div>
                </div>

                <div className="mt-3 rounded-xl border border-hairline bg-panel p-3.5 text-sm text-fg">
                  {p.title && <p className="mb-1 font-bold">{p.title}</p>}
                  <p className="whitespace-pre-wrap">{p.content}</p>
                </div>

                <div className="mt-3 flex flex-col gap-2 sm:flex-row">
                  <input
                    className="input flex-1 text-xs"
                    placeholder="Feedback or approval note..."
                    value={notes[p.id] || ''}
                    onChange={(e) => setNotes((prev) => ({ ...prev, [p.id]: e.target.value }))}
                  />
                  <div className="flex gap-2">
                    <button
                      type="button"
                      disabled={busyId === p.id}
                      onClick={() => void handleApprove(p.id)}
                      className="btn-primary bg-emerald-600 text-xs hover:bg-emerald-700"
                    >
                      <CheckCircle2 className="h-3.5 w-3.5" /> Approve
                    </button>
                    <button
                      type="button"
                      disabled={busyId === p.id}
                      onClick={() => void handleRequestChanges(p.id)}
                      className="btn-danger text-xs"
                    >
                      <XCircle className="h-3.5 w-3.5" /> Request Changes
                    </button>
                  </div>
                </div>
              </div>
            );
          })}
        </div>
      )}

      {/* Active Review Links Manager */}
      <section className="rounded-2xl border border-subtle bg-elevated p-4">
        <div className="mb-3 flex items-center gap-2">
          <Link2 className="h-4 w-4 text-brand" />
          <h3 className="text-sm font-bold text-fg">Active External Client Review Links ({links.length})</h3>
        </div>
        {links.length === 0 ? (
          <p className="text-xs text-muted">No active share links yet. Generate one above to share with clients without login.</p>
        ) : (
          <div className="divide-y divide-hairline">
            {links.map((l) => (
              <div key={l.id} className="flex flex-wrap items-center justify-between gap-2 py-2.5 text-xs">
                <div>
                  <span className="rounded bg-brand-soft px-1.5 py-0.5 font-bold uppercase text-brand-softText">
                    {l.scope_type}
                  </span>
                  <span className="ml-2 font-mono text-muted">{l.target_id.slice(0, 12)}...</span>
                  {l.expires_at && (
                    <span className="ml-2 text-muted">Expires {formatShortDateTime(l.expires_at)}</span>
                  )}
                </div>
                <button
                  type="button"
                  onClick={() => void handleRevokeLink(l.id)}
                  className="btn-danger px-2.5 py-1 text-xs"
                >
                  <Trash2 className="h-3 w-3" /> Revoke
                </button>
              </div>
            ))}
          </div>
        )}
      </section>
    </div>
  );
}
