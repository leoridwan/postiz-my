import React, { useEffect, useMemo, useState } from 'react';
import {
  AlertTriangle,
  ArrowLeft,
  CheckCircle2,
  ExternalLink,
  FlaskConical,
  Loader2,
  Search,
  Sparkles,
  X,
} from 'lucide-react';
import { useToast } from '../context/ToastContext';
import { api } from '../lib/api';
import { navigate } from '../lib/router';
import type { Integration, ProviderCapabilities, TargetOption } from '../types/api';
import { PlatformBadge } from './PlatformBadge';

export function ConnectChannelModal({
  open,
  onClose,
  onConnected,
}: {
  open: boolean;
  onClose: () => void;
  onConnected: (integration: Integration) => void;
}) {
  const { toast } = useToast();
  const [providers, setProviders] = useState<ProviderCapabilities[]>([]);
  const [loading, setLoading] = useState(false);
  const [search, setSearch] = useState('');
  const [category, setCategory] = useState<string>('all');
  const [selected, setSelected] = useState<ProviderCapabilities | null>(null);
  const [customValues, setCustomValues] = useState<Record<string, string>>({});
  const [instanceUrl, setInstanceUrl] = useState('');
  const [sandboxName, setSandboxName] = useState('');
  const [sandboxHandle, setSandboxHandle] = useState('');
  const [tab, setTab] = useState<'live' | 'sandbox'>('live');
  const [busy, setBusy] = useState(false);

  // Two-step target picker
  const [pendingIntegrationId, setPendingIntegrationId] = useState<string | null>(null);
  const [targets, setTargets] = useState<TargetOption[]>([]);

  useEffect(() => {
    if (!open) return;
    setSelected(null);
    setPendingIntegrationId(null);
    setTargets([]);
    setTab('live');
    setLoading(true);
    api
      .listProviders()
      .then((res) => setProviders(Array.isArray(res.providers) ? res.providers : []))
      .catch((e) => toast(e instanceof Error ? e.message : 'Failed to load providers', 'error'))
      .finally(() => setLoading(false));
  }, [open, toast]);

  const filtered = useMemo(() => {
    const q = search.trim().toLowerCase();
    return providers.filter((p) => {
      if (category !== 'all' && p.category !== category) return false;
      if (!q) return true;
      return (
        p.display_name.toLowerCase().includes(q) ||
        p.identifier.toLowerCase().includes(q) ||
        p.category.toLowerCase().includes(q)
      );
    });
  }, [providers, search, category]);

  if (!open) return null;

  const startSelectProvider = (p: ProviderCapabilities) => {
    setSelected(p);
    setTab('live');
    const defaults: Record<string, string> = {};
    for (const f of p.custom_fields || []) {
      defaults[f.key] = f.default_value || '';
    }
    setCustomValues(defaults);
    setInstanceUrl('');
    setSandboxName(`${p.display_name} Demo`);
    setSandboxHandle(`demo_${p.identifier.replace(/[^a-z0-9]/g, '')}`);
  };

  const isOAuth = (p: ProviderCapabilities) =>
    p.auth_kind === 'o_auth2' ||
    p.auth_kind === 'o_auth2_pkce' ||
    p.auth_kind === 'o_auth2_dynamic_instance';

  const handleOAuthStart = async () => {
    if (!selected) return;
    setBusy(true);
    try {
      const res = await api.getAuthUrl(
        selected.identifier,
        selected.auth_kind === 'o_auth2_dynamic_instance' ? instanceUrl.trim() : undefined
      );
      if (res.url) {
        window.location.href = res.url;
      } else {
        toast('Backend did not return an OAuth redirect URL', 'error');
      }
    } catch (err) {
      toast(err instanceof Error ? err.message : 'Failed to start OAuth flow', 'error');
    } finally {
      setBusy(false);
    }
  };

  const handleCustomConnect = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!selected) return;
    setBusy(true);
    try {
      const res = await api.connectIntegration(selected.identifier, {
        custom_fields: customValues,
        instance_url: instanceUrl.trim() || undefined,
      });
      if (res.requires_target_selection && res.targets && res.targets.length > 0) {
        setPendingIntegrationId(res.integration.id);
        setTargets(res.targets);
      } else {
        toast(`Connected ${res.integration.name}`, 'success');
        onConnected(res.integration);
        onClose();
      }
    } catch (err) {
      toast(err instanceof Error ? err.message : 'Failed to connect channel', 'error');
    } finally {
      setBusy(false);
    }
  };

  const handleSelectTarget = async (t: TargetOption) => {
    if (!pendingIntegrationId) return;
    setBusy(true);
    try {
      const res = await api.selectIntegrationTarget(pendingIntegrationId, {
        target_id: t.id,
        name: t.name,
        username: t.username || undefined,
        picture_url: t.picture_url || undefined,
        metadata: t.metadata,
      });
      toast(`Connected ${res.integration.name}`, 'success');
      onConnected(res.integration);
      onClose();
    } catch (err) {
      toast(err instanceof Error ? err.message : 'Target selection failed', 'error');
    } finally {
      setBusy(false);
    }
  };

  const handleSandboxConnect = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!selected) return;
    setBusy(true);
    try {
      const res = await api.demoConnectIntegration({
        provider_id: selected.identifier,
        name: sandboxName.trim() || `${selected.display_name} Sandbox`,
        handle: sandboxHandle.trim() || undefined,
      });
      toast(`Added sandbox channel "${res.integration.name}"`, 'success');
      onConnected(res.integration);
      onClose();
    } catch (err) {
      toast(err instanceof Error ? err.message : 'Failed to create sandbox channel', 'error');
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/65 p-3 backdrop-blur-sm sm:p-5">
      <div className="flex max-h-[90vh] w-full max-w-4xl flex-col overflow-hidden rounded-modal border border-subtle bg-panel shadow-2xl">
        {/* Header */}
        <div className="flex items-center justify-between border-b border-hairline px-5 py-4">
          <div className="flex items-center gap-2.5">
            {selected && (
              <button
                type="button"
                onClick={() => {
                  setSelected(null);
                  setPendingIntegrationId(null);
                  setTargets([]);
                }}
                className="rounded-lg p-1.5 text-muted hover:bg-hover hover:text-fg"
              >
                <ArrowLeft className="h-4 w-4" />
              </button>
            )}
            <div>
              <h2 className="text-lg font-bold text-fg">
                {selected ? `Connect ${selected.display_name}` : 'Connect a Social Channel'}
              </h2>
              <p className="text-xs text-muted">
                {selected
                  ? 'Authenticate with official platform APIs or test with a Sandbox channel.'
                  : `${providers.length} official platforms supported with honest capability profiles.`}
              </p>
            </div>
          </div>
          <button
            type="button"
            onClick={onClose}
            className="rounded-lg p-1.5 text-muted hover:bg-hover hover:text-fg"
          >
            <X className="h-5 w-5" />
          </button>
        </div>

        {/* Body */}
        <div className="min-h-0 flex-1 overflow-y-auto p-5">
          {!selected ? (
            <>
              <div className="mb-4 flex flex-col gap-2 sm:flex-row sm:items-center">
                <div className="relative flex-1">
                  <Search className="pointer-events-none absolute left-3 top-1/2 h-4 w-4 -translate-y-1/2 text-muted" />
                  <input
                    className="input pl-9"
                    placeholder="Search platforms (X, LinkedIn, Instagram, Bluesky, WordPress...)"
                    value={search}
                    onChange={(e) => setSearch(e.target.value)}
                  />
                </div>
                <div className="flex flex-wrap gap-1.5">
                  {['all', 'social', 'video', 'community', 'blog', 'local'].map((cat) => (
                    <button
                      key={cat}
                      type="button"
                      onClick={() => setCategory(cat)}
                      className={`rounded-lg px-2.5 py-1.5 text-xs font-semibold capitalize transition ${
                        category === cat
                          ? 'bg-brand text-white'
                          : 'border border-subtle bg-elevated text-muted hover:text-fg'
                      }`}
                    >
                      {cat}
                    </button>
                  ))}
                </div>
              </div>

              {loading ? (
                <div className="flex items-center justify-center py-16 text-muted">
                  <Loader2 className="mr-2 h-5 w-5 animate-spin" /> Loading platforms...
                </div>
              ) : (
                <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-3">
                  {filtered.map((p) => (
                    <button
                      key={p.identifier}
                      type="button"
                      onClick={() => startSelectProvider(p)}
                      className="group flex flex-col justify-between rounded-xl border border-subtle bg-elevated p-3.5 text-left transition hover:border-brand hover:bg-hover"
                    >
                      <div>
                        <div className="flex items-start justify-between gap-2">
                          <div className="flex items-center gap-2.5">
                            <PlatformBadge providerId={p.identifier} size="md" />
                            <div>
                              <p className="text-sm font-bold text-fg group-hover:text-brand-softText">
                                {p.display_name}
                              </p>
                              <p className="text-[11px] capitalize text-muted">
                                {p.category} · {p.tier}
                              </p>
                            </div>
                          </div>
                          {p.deprecated ? (
                            <span className="rounded-md border border-red-500/40 bg-red-500/15 px-1.5 py-0.5 text-[10px] font-bold text-red-400">
                              DEPRECATED
                            </span>
                          ) : p.identifier === 'hashnode' ? (
                            <span className="rounded-md border border-amber-500/40 bg-amber-500/15 px-1.5 py-0.5 text-[10px] font-bold text-amber-400">
                              PRO API
                            </span>
                          ) : p.configured ? (
                            <span className="rounded-md border border-emerald-500/30 bg-emerald-500/15 px-1.5 py-0.5 text-[10px] font-bold text-emerald-400">
                              READY
                            </span>
                          ) : null}
                        </div>

                        {/* Honest capability pills */}
                        <div className="mt-3 flex flex-wrap gap-1">
                          {p.supports_text_only && (
                            <span className="rounded bg-panel px-1.5 py-0.5 text-[10px] text-muted">Text</span>
                          )}
                          {p.supports_images && (
                            <span className="rounded bg-panel px-1.5 py-0.5 text-[10px] text-muted">
                              Img ({p.max_images})
                            </span>
                          )}
                          {p.supports_video && (
                            <span className="rounded bg-panel px-1.5 py-0.5 text-[10px] text-muted">Video</span>
                          )}
                          {p.supports_threads_or_comments && (
                            <span className="rounded bg-panel px-1.5 py-0.5 text-[10px] text-muted">Threads</span>
                          )}
                          {p.supports_account_analytics && (
                            <span className="rounded bg-brand-soft px-1.5 py-0.5 text-[10px] text-brand-softText">
                              Analytics
                            </span>
                          )}
                        </div>
                      </div>

                      {p.caveats && p.caveats.length > 0 && (
                        <p className="mt-2.5 line-clamp-2 text-[11px] text-muted">{p.caveats[0]}</p>
                      )}
                    </button>
                  ))}
                </div>
              )}
            </>
          ) : pendingIntegrationId ? (
            <div className="mx-auto max-w-lg space-y-3">
              <h3 className="text-base font-bold text-fg">Select Target Page / Channel</h3>
              <p className="text-xs text-muted">Choose which account or page you want to publish to:</p>
              {targets.map((t) => (
                <button
                  key={t.id}
                  type="button"
                  disabled={busy}
                  onClick={() => void handleSelectTarget(t)}
                  className="flex w-full items-center justify-between rounded-xl border border-subtle bg-elevated p-3 text-left hover:border-brand hover:bg-hover"
                >
                  <div>
                    <p className="text-sm font-semibold text-fg">{t.name}</p>
                    {t.username && <p className="text-xs text-muted">@{t.username}</p>}
                  </div>
                  <CheckCircle2 className="h-4 w-4 text-brand" />
                </button>
              ))}
            </div>
          ) : (
            <div className="mx-auto max-w-xl space-y-4">
              {/* Warnings / Caveats */}
              {selected.deprecated && (
                <div className="flex items-start gap-2.5 rounded-xl border border-red-500/40 bg-red-500/10 p-3.5 text-xs text-red-300">
                  <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0" />
                  <div>
                    <p className="font-bold">Deprecated Platform API</p>
                    <p className="mt-0.5">
                      Medium officially archived its Integration Tokens API and no longer issues new tokens. Only
                      legacy existing tokens work.
                    </p>
                  </div>
                </div>
              )}
              {selected.identifier === 'hashnode' && (
                <div className="flex items-start gap-2.5 rounded-xl border border-amber-500/40 bg-amber-500/10 p-3.5 text-xs text-amber-300">
                  <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0" />
                  <div>
                    <p className="font-bold">Hashnode Pro Notice</p>
                    <p className="mt-0.5">
                      Publishing mutations via Hashnode GraphQL API may require a Hashnode Pro account depending on
                      your publication plan.
                    </p>
                  </div>
                </div>
              )}
              {selected.caveats && selected.caveats.length > 0 && (
                <div className="rounded-xl border border-subtle bg-elevated p-3.5 text-xs text-muted">
                  <p className="mb-1.5 font-semibold text-fg">Platform Capabilities & Limits</p>
                  <ul className="list-disc space-y-1 pl-4">
                    <li>
                      Max length: <strong className="text-fg">{selected.max_chars_text.toLocaleString()}</strong> chars
                      {selected.max_chars_with_media !== selected.max_chars_text && (
                        <>
                          {' '}
                          (<strong className="text-fg">{selected.max_chars_with_media.toLocaleString()}</strong> with
                          media)
                        </>
                      )}
                    </li>
                    {selected.caveats.map((c, idx) => (
                      <li key={idx}>{c}</li>
                    ))}
                  </ul>
                </div>
              )}

              {/* Live vs Sandbox Tabs */}
              <div className="flex gap-2 rounded-xl border border-subtle bg-elevated p-1">
                <button
                  type="button"
                  onClick={() => setTab('live')}
                  className={`flex-1 rounded-lg px-3 py-2 text-xs font-semibold transition ${
                    tab === 'live' ? 'bg-brand text-white' : 'text-muted hover:text-fg'
                  }`}
                >
                  Official API Connection
                </button>
                <button
                  type="button"
                  onClick={() => setTab('sandbox')}
                  className={`flex flex-1 items-center justify-center gap-1.5 rounded-lg px-3 py-2 text-xs font-semibold transition ${
                    tab === 'sandbox' ? 'bg-amber-500 text-black' : 'text-muted hover:text-fg'
                  }`}
                >
                  <FlaskConical className="h-3.5 w-3.5" /> Quick Sandbox Channel (Test Mode)
                </button>
              </div>

              {tab === 'live' ? (
                isOAuth(selected) ? (
                  <div className="space-y-4 rounded-xl border border-subtle bg-elevated p-4">
                    {selected.auth_kind === 'o_auth2_dynamic_instance' && (
                      <div>
                        <label className="mb-1 block text-xs font-semibold text-muted">
                          Instance URL (e.g. https://fosstodon.org)
                        </label>
                        <input
                          className="input"
                          placeholder="https://mastodon.social"
                          value={instanceUrl}
                          onChange={(e) => setInstanceUrl(e.target.value)}
                          required
                        />
                      </div>
                    )}
                    {!selected.configured && selected.auth_kind !== 'o_auth2_dynamic_instance' && (
                      <div className="rounded-lg border border-amber-500/30 bg-amber-500/10 p-3 text-xs text-amber-300">
                        OAuth client credentials are not configured yet for {selected.display_name}. Configure them in{' '}
                        <button
                          type="button"
                          onClick={() => {
                            onClose();
                            navigate('/settings');
                          }}
                          className="font-bold underline"
                        >
                          Settings → Provider Setup Wizard
                        </button>{' '}
                        or use the Quick Sandbox Channel tab to test scheduling right now.
                      </div>
                    )}
                    {selected.required_scopes && selected.required_scopes.length > 0 && (
                      <div>
                        <p className="mb-1.5 text-xs font-semibold text-muted">Requested OAuth Scopes</p>
                        <div className="flex flex-wrap gap-1.5">
                          {selected.required_scopes.map((s) => (
                            <code
                              key={s}
                              className="rounded border border-subtle bg-panel px-2 py-0.5 text-[11px] text-fg"
                            >
                              {s}
                            </code>
                          ))}
                        </div>
                      </div>
                    )}
                    <button
                      type="button"
                      disabled={busy}
                      onClick={() => void handleOAuthStart()}
                      className="btn-primary w-full py-2.5"
                    >
                      {busy ? <Loader2 className="h-4 w-4 animate-spin" /> : <ExternalLink className="h-4 w-4" />}
                      Continue to {selected.display_name} OAuth
                    </button>
                  </div>
                ) : (
                  <form onSubmit={handleCustomConnect} className="space-y-3 rounded-xl border border-subtle bg-elevated p-4">
                    {(selected.custom_fields || []).map((f) => (
                      <div key={f.key}>
                        <label className="mb-1 block text-xs font-semibold text-muted">
                          {f.label} {f.required && <span className="text-red-400">*</span>}
                        </label>
                        <input
                          type={f.secret ? 'password' : 'text'}
                          required={f.required}
                          placeholder={f.placeholder}
                          className="input"
                          value={customValues[f.key] ?? ''}
                          onChange={(e) =>
                            setCustomValues((prev) => ({ ...prev, [f.key]: e.target.value }))
                          }
                        />
                      </div>
                    ))}
                    <button type="submit" disabled={busy} className="btn-primary w-full py-2.5">
                      {busy ? <Loader2 className="h-4 w-4 animate-spin" /> : <CheckCircle2 className="h-4 w-4" />}
                      Connect {selected.display_name}
                    </button>
                  </form>
                )
              ) : (
                <form
                  onSubmit={handleSandboxConnect}
                  className="space-y-3 rounded-xl border border-amber-500/30 bg-amber-500/5 p-4"
                >
                  <div className="flex items-start gap-2 text-xs text-amber-300">
                    <Sparkles className="mt-0.5 h-4 w-4 shrink-0" />
                    <p>
                      Creates a clearly-flagged <strong>Sandbox / Test Channel</strong> so you can test the Composer,
                      Calendar drag-and-drop, Approvals, Bulk CSV, and Previews without configuring real OAuth keys.
                    </p>
                  </div>
                  <div>
                    <label className="mb-1 block text-xs font-semibold text-muted">Display Name</label>
                    <input
                      className="input"
                      value={sandboxName}
                      onChange={(e) => setSandboxName(e.target.value)}
                      required
                    />
                  </div>
                  <div>
                    <label className="mb-1 block text-xs font-semibold text-muted">Handle (without @)</label>
                    <input
                      className="input"
                      value={sandboxHandle}
                      onChange={(e) => setSandboxHandle(e.target.value)}
                    />
                  </div>
                  <button type="submit" disabled={busy} className="btn-primary w-full py-2.5">
                    {busy ? <Loader2 className="h-4 w-4 animate-spin" /> : <FlaskConical className="h-4 w-4" />}
                    Add Quick Sandbox Channel
                  </button>
                </form>
              )}
            </div>
          )}
        </div>
      </div>
    </div>
  );
}
