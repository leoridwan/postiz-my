import React, { useEffect, useState } from 'react';
import {
  AlertTriangle,
  Check,
  CheckCircle2,
  Copy,
  Edit3,
  ExternalLink,
  Loader2,
  MessageSquare,
  RefreshCw,
  Send,
  Share2,
  Trash2,
  X,
  XCircle,
} from 'lucide-react';
import { useToast } from '../context/ToastContext';
import { api } from '../lib/api';
import { formatShortDateTime, STATE_META } from '../lib/platforms';
import type { Integration, PostDetailResponse, PostItem } from '../types/api';
import { PlatformBadge } from './PlatformBadge';

export function PostDiagnosticsDrawer({
  postId,
  integrations,
  onClose,
  onEdit,
  onChanged,
}: {
  postId: string | null;
  integrations: Integration[];
  onClose: () => void;
  onEdit: (post: PostItem) => void;
  onChanged: () => void;
}) {
  const { toast } = useToast();
  const [detail, setDetail] = useState<PostDetailResponse | null>(null);
  const [loading, setLoading] = useState(false);
  const [busy, setBusy] = useState(false);
  const [commentText, setCommentText] = useState('');
  const [changeNote, setChangeNote] = useState('');
  const [shareUrl, setShareUrl] = useState<string | null>(null);

  const load = async (id: string) => {
    setLoading(true);
    try {
      const res = await api.getPost(id);
      setDetail(res);
    } catch (e) {
      toast(e instanceof Error ? e.message : 'Failed to load post details', 'error');
    } finally {
      setLoading(false);
    }
  };

  useEffect(() => {
    setShareUrl(null);
    setChangeNote('');
    if (postId) void load(postId);
    else setDetail(null);
  }, [postId]);

  if (!postId) return null;

  const post = detail?.post;
  const integration = integrations.find((i) => i.id === post?.integration_id);
  const st = post ? STATE_META[post.state] || STATE_META.DRAFT : null;

  const runAction = async (fn: () => Promise<unknown>, successMsg: string, closeAfter = false) => {
    setBusy(true);
    try {
      await fn();
      toast(successMsg, 'success');
      onChanged();
      if (closeAfter) onClose();
      else if (postId) await load(postId);
    } catch (err) {
      toast(err instanceof Error ? err.message : 'Action failed', 'error');
    } finally {
      setBusy(false);
    }
  };

  const handleAddComment = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!commentText.trim() || !post) return;
    setBusy(true);
    try {
      await api.addPostComment(post.id, { content: commentText.trim() });
      setCommentText('');
      await load(post.id);
    } catch (err) {
      toast(err instanceof Error ? err.message : 'Failed to post comment', 'error');
    } finally {
      setBusy(false);
    }
  };

  const handleCreateReviewLink = async () => {
    if (!post) return;
    setBusy(true);
    try {
      const res = await api.createReviewLink({
        scope_type: 'post',
        target_id: post.id,
        allow_approval: true,
        allow_comments: true,
        expires_in_days: 7,
      });
      const fullUrl = res.url?.startsWith('http')
        ? res.url
        : `${window.location.origin}/review/${res.token}`;
      setShareUrl(fullUrl);
      await navigator.clipboard?.writeText(fullUrl).catch(() => {});
      toast('Client review link created & copied!', 'success');
    } catch (err) {
      toast(err instanceof Error ? err.message : 'Failed to create review link', 'error');
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="fixed inset-0 z-50 flex justify-end bg-black/60 backdrop-blur-sm">
      <div className="flex h-full w-full max-w-xl flex-col border-l border-subtle bg-panel shadow-2xl">
        {/* Header */}
        <div className="flex items-center justify-between border-b border-hairline px-5 py-4">
          <div className="flex items-center gap-2.5">
            {post && (
              <PlatformBadge providerId={integration?.provider_id || post.provider_id || 'x'} size="md" />
            )}
            <div>
              <h2 className="text-base font-bold text-fg">Post Diagnostics & Approval</h2>
              <p className="text-xs text-muted">
                {integration?.custom_name || integration?.name || post?.integration_name || 'Loading...'}
              </p>
            </div>
          </div>
          <button type="button" onClick={onClose} className="rounded-lg p-1.5 text-muted hover:bg-hover hover:text-fg">
            <X className="h-5 w-5" />
          </button>
        </div>

        {/* Body */}
        <div className="min-h-0 flex-1 space-y-5 overflow-y-auto p-5">
          {loading || !post ? (
            <div className="flex items-center justify-center py-16 text-muted">
              <Loader2 className="mr-2 h-5 w-5 animate-spin" /> Loading post...
            </div>
          ) : (
            <>
              {/* Status & Actions */}
              <div className="flex flex-wrap items-center justify-between gap-2">
                {st && (
                  <span className={`inline-flex items-center gap-1.5 rounded-full border px-3 py-1 text-xs font-bold ${st.badgeClass}`}>
                    <span className={`h-2 w-2 rounded-full ${st.dotClass}`} />
                    {st.label}
                  </span>
                )}
                <span className="text-xs text-muted">
                  Scheduled: <strong className="text-fg">{formatShortDateTime(post.publish_at, post.timezone_name)}</strong> ({post.timezone_name})
                </span>
              </div>

              {/* Error / Remediation Banner */}
              {(post.last_error_message || post.remediation_hint) && (
                <div className="rounded-xl border border-red-500/40 bg-red-500/10 p-3.5 text-xs">
                  <p className="flex items-center gap-1.5 font-bold text-red-400">
                    <AlertTriangle className="h-4 w-4" />
                    {post.last_error_code ? `Error: ${post.last_error_code}` : 'Publishing Error'}
                  </p>
                  {post.last_error_message && <p className="mt-1 text-red-200">{post.last_error_message}</p>}
                  {post.remediation_hint && (
                    <p className="mt-1.5 rounded-lg bg-black/25 p-2 text-amber-300">
                      <strong>Remediation:</strong> {post.remediation_hint}
                    </p>
                  )}
                </div>
              )}

              {/* Content Card */}
              <div className="rounded-xl border border-subtle bg-elevated p-4">
                {post.title && <h3 className="mb-1.5 text-sm font-bold text-fg">{post.title}</h3>}
                <p className="whitespace-pre-wrap text-sm text-fg">{post.content}</p>
                {post.release_url && (
                  <a
                    href={post.release_url}
                    target="_blank"
                    rel="noreferrer"
                    className="mt-3 inline-flex items-center gap-1.5 text-xs font-semibold text-brand-softText hover:underline"
                  >
                    <ExternalLink className="h-3.5 w-3.5" /> View Live Published Post
                  </a>
                )}
              </div>

              {/* Primary Action Toolbar */}
              <div className="flex flex-wrap gap-2">
                <button type="button" onClick={() => onEdit(post)} className="btn-secondary text-xs">
                  <Edit3 className="h-3.5 w-3.5" /> Edit
                </button>
                {post.state !== 'PUBLISHED' && (
                  <button
                    type="button"
                    disabled={busy}
                    onClick={() => void runAction(() => api.publishPostNow(post.id), 'Publish triggered!')}
                    className="btn-primary text-xs"
                  >
                    <Send className="h-3.5 w-3.5" /> Publish Now
                  </button>
                )}
                {(post.state === 'ERROR' || post.state === 'UNCONFIRMED') && (
                  <button
                    type="button"
                    disabled={busy}
                    onClick={() => void runAction(() => api.retryPost(post.id), 'Post re-queued for retry')}
                    className="btn-ai text-xs"
                  >
                    <RefreshCw className="h-3.5 w-3.5" /> Retry
                  </button>
                )}
                <button
                  type="button"
                  disabled={busy}
                  onClick={() => void runAction(() => api.duplicatePost(post.id), 'Post duplicated as draft')}
                  className="btn-secondary text-xs"
                >
                  <Copy className="h-3.5 w-3.5" /> Duplicate
                </button>
                <button
                  type="button"
                  disabled={busy}
                  onClick={() => void handleCreateReviewLink()}
                  className="btn-secondary text-xs"
                >
                  <Share2 className="h-3.5 w-3.5" /> Client Review Link
                </button>
                <button
                  type="button"
                  disabled={busy}
                  onClick={() => {
                    if (window.confirm('Delete this post?')) {
                      void runAction(() => api.deletePost(post.id), 'Post deleted', true);
                    }
                  }}
                  className="btn-danger text-xs"
                >
                  <Trash2 className="h-3.5 w-3.5" /> Delete
                </button>
              </div>

              {shareUrl && (
                <div className="flex items-center justify-between gap-2 rounded-xl border border-brand/40 bg-brand-soft p-3 text-xs">
                  <div className="min-w-0 flex-1">
                    <p className="font-bold text-brand-softText">External Client Review URL (No Login Required)</p>
                    <p className="truncate font-mono text-[11px] text-fg">{shareUrl}</p>
                  </div>
                  <button
                    type="button"
                    onClick={() => {
                      void navigator.clipboard?.writeText(shareUrl);
                      toast('Copied link', 'success');
                    }}
                    className="btn-secondary shrink-0 px-2.5 py-1 text-xs"
                  >
                    Copy
                  </button>
                </div>
              )}

              {/* Approval Controls */}
              {(post.state === 'PENDING_APPROVAL' || post.state === 'CHANGES_REQUESTED' || post.state === 'DRAFT') && (
                <div className="space-y-2.5 rounded-xl border border-amber-500/30 bg-amber-500/5 p-3.5">
                  <p className="text-xs font-bold text-amber-400">Approval Workflow</p>
                  <input
                    className="input text-xs"
                    placeholder="Optional approval note or required change request..."
                    value={changeNote}
                    onChange={(e) => setChangeNote(e.target.value)}
                  />
                  <div className="flex gap-2">
                    <button
                      type="button"
                      disabled={busy}
                      onClick={() =>
                        void runAction(() => api.approvePost(post.id, changeNote || undefined), 'Post approved & scheduled!')
                      }
                      className="btn-primary flex-1 bg-emerald-600 text-xs hover:bg-emerald-700"
                    >
                      <CheckCircle2 className="h-3.5 w-3.5" /> Approve & Queue
                    </button>
                    <button
                      type="button"
                      disabled={busy}
                      onClick={() => {
                        if (!changeNote.trim()) {
                          toast('Add a note explaining requested changes', 'warning');
                          return;
                        }
                        void runAction(() => api.requestChangesPost(post.id, changeNote.trim()), 'Changes requested');
                      }}
                      className="btn-danger flex-1 text-xs"
                    >
                      <XCircle className="h-3.5 w-3.5" /> Request Changes
                    </button>
                  </div>
                </div>
              )}

              {/* Execution Attempts Trace */}
              <div>
                <h3 className="mb-2 text-xs font-bold uppercase tracking-wider text-muted">
                  Execution Attempts Trace ({detail?.attempts?.length || 0})
                </h3>
                {!detail?.attempts || detail.attempts.length === 0 ? (
                  <p className="rounded-xl border border-subtle bg-elevated p-3 text-xs text-muted">
                    No execution attempts recorded yet.
                  </p>
                ) : (
                  <div className="space-y-2">
                    {detail.attempts.map((a) => (
                      <div key={a.id} className="rounded-xl border border-subtle bg-elevated p-3 text-xs">
                        <div className="flex items-center justify-between gap-2">
                          <span className="font-bold text-fg">
                            Attempt #{a.attempt_no} ·{' '}
                            <span
                              className={
                                a.outcome === 'success'
                                  ? 'text-emerald-400'
                                  : a.outcome === 'pending'
                                    ? 'text-sky-400'
                                    : 'text-red-400'
                              }
                            >
                              {a.outcome}
                            </span>
                          </span>
                          <span className="text-[11px] text-muted">
                            {a.http_status ? `HTTP ${a.http_status} · ` : ''}
                            {formatShortDateTime(a.started_at)}
                          </span>
                        </div>
                        {a.provider_message && <p className="mt-1 text-muted">{a.provider_message}</p>}
                        {a.remediation_hint && (
                          <p className="mt-1 text-amber-400">Hint: {a.remediation_hint}</p>
                        )}
                        {a.request_id && (
                          <p className="mt-1 font-mono text-[10px] text-muted">req_id: {a.request_id}</p>
                        )}
                      </div>
                    ))}
                  </div>
                )}
              </div>

              {/* Threaded Review Comments */}
              <div>
                <h3 className="mb-2 flex items-center gap-1.5 text-xs font-bold uppercase tracking-wider text-muted">
                  <MessageSquare className="h-3.5 w-3.5" /> Review Comments ({detail?.comments?.length || 0})
                </h3>
                <div className="space-y-2">
                  {(detail?.comments || []).map((c) => (
                    <div
                      key={c.id}
                      className={`rounded-xl border p-3 text-xs ${
                        c.resolved_at ? 'border-subtle bg-elevated/40 opacity-65' : 'border-subtle bg-elevated'
                      }`}
                    >
                      <div className="flex items-center justify-between gap-2">
                        <span className="font-bold text-fg">{c.display_name || c.author_name || 'Team Member'}</span>
                        <div className="flex items-center gap-2">
                          <span className="text-[10px] text-muted">{formatShortDateTime(c.created_at)}</span>
                          <button
                            type="button"
                            onClick={() =>
                              void runAction(
                                () => api.resolvePostComment(c.id, !c.resolved_at),
                                c.resolved_at ? 'Comment reopened' : 'Comment resolved'
                              )
                            }
                            className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-[10px] font-semibold text-emerald-400 hover:bg-emerald-500/10"
                          >
                            <Check className="h-3 w-3" /> {c.resolved_at ? 'Reopen' : 'Resolve'}
                          </button>
                        </div>
                      </div>
                      {c.anchor_quote && (
                        <blockquote className="mt-1 border-l-2 border-brand pl-2 italic text-muted">
                          "{c.anchor_quote}"
                        </blockquote>
                      )}
                      <p className="mt-1 whitespace-pre-wrap text-fg">{c.content}</p>
                    </div>
                  ))}
                </div>
                <form onSubmit={handleAddComment} className="mt-2.5 flex gap-2">
                  <input
                    className="input flex-1 text-xs"
                    placeholder="Leave a review comment..."
                    value={commentText}
                    onChange={(e) => setCommentText(e.target.value)}
                  />
                  <button type="submit" disabled={busy || !commentText.trim()} className="btn-primary px-3 text-xs">
                    Comment
                  </button>
                </form>
              </div>
            </>
          )}
        </div>
      </div>
    </div>
  );
}
