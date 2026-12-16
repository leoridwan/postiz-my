import React, { useCallback, useEffect, useState } from 'react';
import { CheckCircle2, Loader2, MessageSquare, Moon, Sun, XCircle } from 'lucide-react';
import { PlatformPreview } from '../components/PlatformPreview';
import { useTheme } from '../context/ThemeContext';
import { useToast } from '../context/ToastContext';
import { api } from '../lib/api';
import { formatShortDateTime, STATE_META } from '../lib/platforms';
import type { PublicReviewPayload } from '../types/api';

export function PublicReviewPage({ token }: { token: string }) {
  const { theme, toggleTheme } = useTheme();
  const { toast } = useToast();
  const [data, setData] = useState<PublicReviewPayload | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [displayName, setDisplayName] = useState(() => {
    try {
      return localStorage.getItem('postiz-my-reviewer-name') || '';
    } catch {
      return '';
    }
  });
  const [commentByPost, setCommentByPost] = useState<Record<string, string>>({});
  const [anchorByPost, setAnchorByPost] = useState<Record<string, string>>({});
  const [busy, setBusy] = useState(false);
  const [sourceRepo, setSourceRepo] = useState('https://github.com/postiz-my/postiz-my');
  const [licenseName, setLicenseName] = useState('AGPL-3.0-only');

  useEffect(() => {
    api
      .authStatus()
      .then((s) => {
        if (s.source_repo) setSourceRepo(s.source_repo);
        if (s.license) setLicenseName(s.license);
      })
      .catch(() => {});
  }, []);

  const load = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      const res = await api.getPublicReview(token);
      setData(res);
    } catch (e) {
      setError(e instanceof Error ? e.message : 'This review link is invalid or has expired.');
    } finally {
      setLoading(false);
    }
  }, [token]);

  useEffect(() => {
    void load();
  }, [load]);

  const saveName = (v: string) => {
    setDisplayName(v);
    try {
      localStorage.setItem('postiz-my-reviewer-name', v);
    } catch {
      // ignore
    }
  };

  const handleDecision = async (postId: string, decision: 'approve' | 'request_changes') => {
    if (!displayName.trim()) {
      toast('Please enter your name first', 'warning');
      return;
    }
    setBusy(true);
    try {
      await api.postPublicReviewDecision(token, {
        post_id: postId,
        decision,
        display_name: displayName.trim(),
        note: commentByPost[postId]?.trim() || undefined,
      });
      toast(decision === 'approve' ? 'Post approved!' : 'Requested changes submitted!', 'success');
      await load();
    } catch (e) {
      toast(e instanceof Error ? e.message : 'Failed to submit decision', 'error');
    } finally {
      setBusy(false);
    }
  };

  const handleComment = async (postId: string) => {
    if (!displayName.trim()) {
      toast('Please enter your name first', 'warning');
      return;
    }
    const content = (commentByPost[postId] || '').trim();
    if (!content) return;
    setBusy(true);
    try {
      await api.postPublicReviewComment(token, {
        post_id: postId,
        display_name: displayName.trim(),
        content,
        anchor_quote: anchorByPost[postId]?.trim() || undefined,
      });
      setCommentByPost((prev) => ({ ...prev, [postId]: '' }));
      setAnchorByPost((prev) => ({ ...prev, [postId]: '' }));
      toast('Comment added', 'success');
      await load();
    } catch (e) {
      toast(e instanceof Error ? e.message : 'Failed to add comment', 'error');
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="min-h-screen bg-canvas text-fg">
      <header className="sticky top-0 z-20 border-b border-subtle bg-panel/95 px-4 py-3.5 backdrop-blur">
        <div className="mx-auto flex max-w-4xl flex-wrap items-center justify-between gap-3">
          <div className="flex items-center gap-2.5">
            <span className="flex h-9 w-9 items-center justify-center rounded-xl bg-brand font-bold text-white">P</span>
            <div>
              <h1 className="text-base font-bold text-fg">Client Content Review</h1>
              <p className="text-xs text-muted">Preview scheduled posts, leave feedback, and approve — no login required.</p>
            </div>
          </div>
          <div className="flex items-center gap-2">
            <input
              className="input w-48 py-1.5 text-xs"
              placeholder="Your Name (for comments)"
              value={displayName}
              onChange={(e) => saveName(e.target.value)}
            />
            <button
              type="button"
              onClick={toggleTheme}
              className="flex h-9 w-9 items-center justify-center rounded-lg border border-subtle bg-elevated text-muted hover:text-fg"
            >
              {theme === 'dark' ? <Sun className="h-4 w-4" /> : <Moon className="h-4 w-4" />}
            </button>
          </div>
        </div>
      </header>

      <main className="mx-auto max-w-4xl space-y-6 px-4 py-6">
        {loading ? (
          <div className="flex items-center justify-center py-20 text-muted">
            <Loader2 className="mr-2 h-5 w-5 animate-spin" /> Loading review bundle...
          </div>
        ) : error || !data ? (
          <div className="rounded-2xl border border-red-500/30 bg-red-500/10 p-8 text-center">
            <p className="text-base font-bold text-red-400">Review Link Unavailable</p>
            <p className="mt-1 text-xs text-muted">{error}</p>
          </div>
        ) : (
          data.posts.map((post) => {
            const st = STATE_META[post.state] || STATE_META.PENDING_APPROVAL;
            const postComments = (data.comments || []).filter((c) => c.post_id === post.id);
            return (
              <div key={post.id} className="grid grid-cols-1 gap-5 rounded-2xl border border-subtle bg-panel p-5 lg:grid-cols-12">
                <div className="space-y-3 lg:col-span-7">
                  <div className="flex items-center justify-between gap-2">
                    <span className="text-xs text-muted">
                      Scheduled: <strong className="text-fg">{formatShortDateTime(post.publish_at, post.timezone_name)}</strong>
                    </span>
                    <span className={`rounded-full border px-2.5 py-0.5 text-[11px] font-bold ${st.badgeClass}`}>
                      {st.label}
                    </span>
                  </div>
                  <PlatformPreview
                    providerId={post.provider_id || 'x'}
                    content={post.content}
                    title={post.title || undefined}
                    media={post.media || []}
                  />
                  {data.allow_approval && (
                    <div className="flex flex-wrap gap-2 pt-2">
                      <button
                        type="button"
                        disabled={busy}
                        onClick={() => void handleDecision(post.id, 'approve')}
                        className="btn-primary flex-1 bg-emerald-600 text-xs hover:bg-emerald-700"
                      >
                        <CheckCircle2 className="h-4 w-4" /> Approve Post
                      </button>
                      <button
                        type="button"
                        disabled={busy}
                        onClick={() => void handleDecision(post.id, 'request_changes')}
                        className="btn-danger flex-1 text-xs"
                      >
                        <XCircle className="h-4 w-4" /> Request Changes
                      </button>
                    </div>
                  )}
                </div>

                <div className="flex flex-col justify-between space-y-3 border-t border-hairline pt-4 lg:col-span-5 lg:border-l lg:border-t-0 lg:pl-5 lg:pt-0">
                  <div>
                    <h3 className="mb-2 flex items-center gap-1.5 text-xs font-bold uppercase tracking-wider text-muted">
                      <MessageSquare className="h-3.5 w-3.5" /> Comments ({postComments.length})
                    </h3>
                    <div className="max-h-64 space-y-2 overflow-y-auto">
                      {postComments.length === 0 ? (
                        <p className="text-xs text-muted">No comments yet.</p>
                      ) : (
                        postComments.map((c) => (
                          <div key={c.id} className="rounded-xl border border-subtle bg-elevated p-2.5 text-xs">
                            <div className="flex items-center justify-between">
                              <span className="font-bold text-fg">{c.display_name || c.author_name || 'Reviewer'}</span>
                              <span className="text-[10px] text-muted">{formatShortDateTime(c.created_at)}</span>
                            </div>
                            {c.anchor_quote && (
                              <blockquote className="mt-1 border-l-2 border-brand pl-2 italic text-muted">
                                "{c.anchor_quote}"
                              </blockquote>
                            )}
                            <p className="mt-1 text-fg">{c.content}</p>
                          </div>
                        ))
                      )}
                    </div>
                  </div>

                  {data.allow_comments && (
                    <div className="space-y-2 border-t border-hairline pt-3">
                      <input
                        className="input py-1.5 text-xs"
                        placeholder="Optional quoted text to anchor comment..."
                        value={anchorByPost[post.id] || ''}
                        onChange={(e) => setAnchorByPost((prev) => ({ ...prev, [post.id]: e.target.value }))}
                      />
                      <textarea
                        rows={2}
                        className="input text-xs"
                        placeholder="Write feedback or note..."
                        value={commentByPost[post.id] || ''}
                        onChange={(e) => setCommentByPost((prev) => ({ ...prev, [post.id]: e.target.value }))}
                      />
                      <button
                        type="button"
                        disabled={busy || !(commentByPost[post.id] || '').trim()}
                        onClick={() => void handleComment(post.id)}
                        className="btn-secondary w-full text-xs"
                      >
                        Post Comment
                      </button>
                    </div>
                  )}
                </div>
              </div>
            );
          })
        )}
      </main>

      <footer className="mx-auto max-w-4xl border-t border-hairline px-4 py-6 text-center text-[11px] text-muted">
        Powered by <strong className="text-fg">postiz-my</strong> · Open Source under{' '}
        <a
          href={sourceRepo}
          target="_blank"
          rel="noreferrer"
          className="underline hover:text-fg"
        >
          {licenseName}
        </a>{' '}
        ·{' '}
        <a
          href={sourceRepo}
          target="_blank"
          rel="noreferrer"
          className="underline hover:text-fg"
        >
          Source Code
        </a>
      </footer>
    </div>
  );
}
