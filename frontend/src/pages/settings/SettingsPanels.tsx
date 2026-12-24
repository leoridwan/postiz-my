import React, { useEffect, useState } from 'react';
import {
  Activity,
  Bot,
  CheckCircle2,
  Copy,
  KeyRound,
  Loader2,
  Megaphone,
  Play,
  Plus,
  Send,
  Shield,
  Trash2,
  Webhook,
} from 'lucide-react';
import { PlatformBadge } from '../../components/PlatformBadge';
import { useAuth } from '../../context/AuthContext';
import { useToast } from '../../context/ToastContext';
import { api } from '../../lib/api';
import { formatShortDateTime } from '../../lib/platforms';
import type {
  AdminOverview,
  ProviderCapabilities,
  ProviderConfigEntry,
  WebhookConfig,
  WebhookDelivery,
} from '../../types/api';

/* ============================================================================
 * 1. PROVIDER SETUP WIZARD (25 platforms + AI Provider Setup)
 * ========================================================================== */
export function ProviderSetupPanel() {
  const { toast } = useToast();
  const [providers, setProviders] = useState<ProviderCapabilities[]>([]);
  const [configs, setConfigs] = useState<Record<string, ProviderConfigEntry>>({});
  const [loading, setLoading] = useState(true);
  const [selectedId, setSelectedId] = useState<string>('x');
  const [clientId, setClientId] = useState('');
  const [clientSecret, setClientSecret] = useState('');
  const [enabled, setEnabled] = useState(true);
  const [saving, setSaving] = useState(false);
  const [testing, setTesting] = useState(false);

  // AI Provider Setup (provider_id = "ai")
  const [aiBaseUrl, setAiBaseUrl] = useState('https://api.openai.com/v1');
  const [aiModel, setAiModel] = useState('gpt-4o-mini');
  const [aiApiKey, setAiApiKey] = useState('');
  const [aiSaving, setAiSaving] = useState(false);
  const [aiTesting, setAiTesting] = useState(false);

  const testAiConfig = async () => {
    setAiTesting(true);
    try {
      const res = await api.testProviderConfig('ai');
      toast(res.message || (res.ok ? 'AI connection verified!' : 'AI test failed'), res.ok ? 'success' : 'error');
    } catch (err) {
      toast(err instanceof Error ? err.message : 'AI connection test failed', 'error');
    } finally {
      setAiTesting(false);
    }
  };

  const load = async () => {
    setLoading(true);
    try {
      const [pRes, cRes] = await Promise.allSettled([api.listProviders(), api.listProviderConfigs()]);
      if (pRes.status === 'fulfilled') setProviders(pRes.value.providers || []);
      if (cRes.status === 'fulfilled') {
        const map: Record<string, ProviderConfigEntry> = {};
        for (const c of cRes.value.configs || []) map[c.provider_id] = c;
        setConfigs(map);
        if (map['ai']) {
          const ex = map['ai'].extra_config || {};
          if (ex.base_url) setAiBaseUrl(ex.base_url);
          if (ex.model) setAiModel(ex.model);
        }
      }
    } finally {
      setLoading(false);
    }
  };

  useEffect(() => {
    void load();
  }, []);

  useEffect(() => {
    const cfg = configs[selectedId];
    setClientId(cfg?.client_id || '');
    setClientSecret('');
    setEnabled(cfg ? cfg.enabled : true);
  }, [selectedId, configs]);

  const currentProvider = providers.find((p) => p.identifier === selectedId);
  const currentCfg = configs[selectedId];
  const callbackUrl =
    currentProvider?.callback_url ||
    `${window.location.origin}/api/v1/integrations/callback/${selectedId}`;

  const saveProvider = async (e: React.FormEvent) => {
    e.preventDefault();
    setSaving(true);
    try {
      await api.saveProviderConfig(selectedId, {
        client_id: clientId.trim() || undefined,
        client_secret: clientSecret.trim() || undefined,
        enabled,
      });
      toast(`Saved encrypted credentials for ${currentProvider?.display_name || selectedId}`, 'success');
      setClientSecret('');
      await load();
    } catch (err) {
      toast(err instanceof Error ? err.message : 'Failed to save provider config', 'error');
    } finally {
      setSaving(false);
    }
  };

  const testProvider = async () => {
    setTesting(true);
    try {
      const res = await api.testProviderConfig(selectedId);
      toast(res.message || (res.ok ? 'Credentials valid!' : 'Validation failed'), res.ok ? 'success' : 'error');
    } catch (err) {
      toast(err instanceof Error ? err.message : 'Credential test failed', 'error');
    } finally {
      setTesting(false);
    }
  };

  const saveAiConfig = async (e: React.FormEvent) => {
    e.preventDefault();
    setAiSaving(true);
    try {
      await api.saveProviderConfig('ai', {
        client_id: aiModel.trim(),
        client_secret: aiApiKey.trim() || undefined,
        extra_config: { base_url: aiBaseUrl.trim(), model: aiModel.trim() },
        enabled: true,
      });
      setAiApiKey('');
      toast('AI Provider configuration saved (encrypted at rest)', 'success');
      await load();
    } catch (err) {
      toast(err instanceof Error ? err.message : 'Failed to save AI config', 'error');
    } finally {
      setAiSaving(false);
    }
  };

  if (loading) {
    return (
      <div className="flex items-center justify-center py-12 text-muted">
        <Loader2 className="mr-2 h-5 w-5 animate-spin" /> Loading provider wizard...
      </div>
    );
  }

  return (
    <div className="space-y-6">
      {/* AI Provider Setup Card */}
      <form onSubmit={saveAiConfig} className="space-y-3 rounded-2xl border border-ai/30 bg-ai/5 p-5">
        <div className="flex items-center justify-between gap-2">
          <div className="flex items-center gap-2">
            <Bot className="h-5 w-5 text-ai" />
            <div>
              <h3 className="text-sm font-bold text-fg">AI Provider Setup (OpenAI-Compatible)</h3>
              <p className="text-xs text-muted">
                Powers Composer AI Assist and Copilot. Works with OpenAI, OpenRouter, Ollama, or Gemini OpenAI endpoint.
              </p>
            </div>
          </div>
          <span className="rounded-full border border-subtle bg-panel px-2.5 py-0.5 text-[11px] font-bold text-fg">
            Source: {configs['ai']?.source || 'none'}
          </span>
        </div>
        <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
          <div>
            <label className="mb-1 block text-xs font-semibold text-muted">API Base URL</label>
            <input className="input text-xs" value={aiBaseUrl} onChange={(e) => setAiBaseUrl(e.target.value)} required />
          </div>
          <div>
            <label className="mb-1 block text-xs font-semibold text-muted">Model ID</label>
            <input className="input text-xs" value={aiModel} onChange={(e) => setAiModel(e.target.value)} required />
          </div>
          <div>
            <label className="mb-1 block text-xs font-semibold text-muted">
              API Key {configs['ai']?.has_secret ? '(saved — leave blank to keep)' : ''}
            </label>
            <input
              type="password"
              className="input text-xs"
              placeholder="sk-..."
              value={aiApiKey}
              onChange={(e) => setAiApiKey(e.target.value)}
            />
          </div>
        </div>
        <div className="flex flex-wrap items-center gap-1.5 text-[11px]">
          <span className="font-semibold text-muted">Quick presets:</span>
          {[
            { label: 'OpenRouter (Free Auto)', url: 'https://openrouter.ai/api/v1', model: 'openrouter/free' },
            { label: 'OpenAI', url: 'https://api.openai.com/v1', model: 'gpt-4o-mini' },
            { label: 'Gemini', url: 'https://generativelanguage.googleapis.com/v1beta/openai', model: 'gemini-2.5-flash' },
            { label: 'Groq', url: 'https://api.groq.com/openai/v1', model: 'llama-3.3-70b-versatile' },
          ].map((preset) => (
            <button
              key={preset.label}
              type="button"
              onClick={() => {
                setAiBaseUrl(preset.url);
                setAiModel(preset.model);
              }}
              className="rounded-lg border border-subtle bg-panel px-2 py-1 font-medium text-fg transition hover:border-ai"
            >
              {preset.label}
            </button>
          ))}
        </div>
        <div className="flex flex-wrap justify-end gap-2">
          <button
            type="button"
            disabled={aiTesting || !configs['ai']?.has_secret}
            onClick={testAiConfig}
            className="btn-secondary text-xs"
          >
            {aiTesting ? 'Testing...' : 'Test AI Connection'}
          </button>
          <button type="submit" disabled={aiSaving} className="btn-ai text-xs">
            {aiSaving ? 'Saving...' : 'Save AI Provider'}
          </button>
        </div>
      </form>

      {/* 25 Social Platform Providers */}
      <div className="grid grid-cols-1 gap-4 lg:grid-cols-12">
        <div className="max-h-[520px] space-y-1 overflow-y-auto rounded-2xl border border-subtle bg-elevated p-2.5 lg:col-span-5">
          {providers.map((p) => {
            const cfg = configs[p.identifier];
            const src = cfg?.source || (p.configured ? 'env' : 'none');
            return (
              <button
                key={p.identifier}
                type="button"
                onClick={() => setSelectedId(p.identifier)}
                className={`flex w-full items-center justify-between gap-2 rounded-xl px-3 py-2 text-left transition ${
                  selectedId === p.identifier ? 'bg-brand-soft text-brand-softText' : 'hover:bg-hover'
                }`}
              >
                <div className="flex min-w-0 items-center gap-2">
                  <PlatformBadge providerId={p.identifier} size="xs" />
                  <span className="truncate text-xs font-semibold text-fg">{p.display_name}</span>
                </div>
                <span
                  className={`shrink-0 rounded px-1.5 py-0.5 text-[10px] font-bold uppercase ${
                    src === 'db'
                      ? 'bg-emerald-500/15 text-emerald-400'
                      : src === 'env'
                        ? 'bg-sky-500/15 text-sky-400'
                        : 'bg-panel text-muted'
                  }`}
                >
                  {src === 'none' ? 'Not set' : src}
                </span>
              </button>
            );
          })}
        </div>

        <div className="rounded-2xl border border-subtle bg-elevated p-5 lg:col-span-7">
          {currentProvider ? (
            <form onSubmit={saveProvider} className="space-y-4">
              <div className="flex items-center justify-between gap-2">
                <div className="flex items-center gap-2.5">
                  <PlatformBadge providerId={currentProvider.identifier} size="md" />
                  <div>
                    <h3 className="text-base font-bold text-fg">{currentProvider.display_name}</h3>
                    <p className="text-xs text-muted">
                      Auth: <code>{currentProvider.auth_kind}</code> · Source:{' '}
                      <strong>{currentCfg?.source || 'Not configured'}</strong>
                    </p>
                  </div>
                </div>
                <button
                  type="button"
                  disabled={testing}
                  onClick={() => void testProvider()}
                  className="btn-secondary text-xs"
                >
                  {testing ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <CheckCircle2 className="h-3.5 w-3.5 text-emerald-400" />}
                  Test Credentials
                </button>
              </div>

              {/* Copyable Callback URL */}
              <div>
                <label className="mb-1 block text-xs font-semibold text-muted">Auto-Generated OAuth Callback URL</label>
                <div className="flex gap-1.5">
                  <input readOnly className="input flex-1 font-mono text-xs" value={callbackUrl} />
                  <button
                    type="button"
                    onClick={() => {
                      void navigator.clipboard?.writeText(callbackUrl);
                      toast('Callback URL copied', 'success');
                    }}
                    className="btn-secondary px-3 text-xs"
                  >
                    <Copy className="h-3.5 w-3.5" />
                  </button>
                </div>
              </div>

              {/* Required Scopes Checklist */}
              {currentProvider.required_scopes && currentProvider.required_scopes.length > 0 && (
                <div>
                  <label className="mb-1.5 block text-xs font-semibold text-muted">Required Scopes Checklist</label>
                  <div className="flex flex-wrap gap-1.5">
                    {currentProvider.required_scopes.map((s) => (
                      <code key={s} className="rounded-lg border border-subtle bg-panel px-2 py-1 text-[11px] text-fg">
                        ✓ {s}
                      </code>
                    ))}
                  </div>
                </div>
              )}

              <div>
                <label className="mb-1 block text-xs font-semibold text-muted">
                  Client ID / App Key {currentProvider.env_client_id_var ? `(${currentProvider.env_client_id_var})` : ''}
                </label>
                <input
                  className="input font-mono text-xs"
                  placeholder="Enter Client ID / App Key"
                  value={clientId}
                  onChange={(e) => setClientId(e.target.value)}
                />
              </div>

              <div>
                <label className="mb-1 block text-xs font-semibold text-muted">
                  Client Secret (AES-256-GCM encrypted at rest){' '}
                  {currentCfg?.has_secret ? '— already stored, leave blank to keep' : ''}
                </label>
                <input
                  type="password"
                  className="input font-mono text-xs"
                  placeholder="Enter Client Secret"
                  value={clientSecret}
                  onChange={(e) => setClientSecret(e.target.value)}
                />
              </div>

              <label className="flex items-center gap-2 text-xs text-fg">
                <input
                  type="checkbox"
                  checked={enabled}
                  onChange={(e) => setEnabled(e.target.checked)}
                  className="h-4 w-4 accent-brand"
                />
                Enable this provider for workspace members
              </label>

              <div className="flex justify-end">
                <button type="submit" disabled={saving} className="btn-primary text-xs">
                  <KeyRound className="h-3.5 w-3.5" /> {saving ? 'Encrypting & Saving...' : 'Save Credentials'}
                </button>
              </div>
            </form>
          ) : null}
        </div>
      </div>
    </div>
  );
}

/* ============================================================================
 * 2. WEBHOOKS & DELIVERY LOGS
 * ========================================================================== */
const WEBHOOK_EVENTS = [
  'post.published',
  'post.failed',
  'post.approved',
  'post.changes_requested',
  'channel.refresh_needed',
];

export function WebhooksPanel() {
  const { toast } = useToast();
  const [hooks, setHooks] = useState<WebhookConfig[]>([]);
  const [name, setName] = useState('');
  const [url, setUrl] = useState('');
  const [secret, setSecret] = useState('');
  const [events, setEvents] = useState<string[]>(['post.published', 'post.failed']);
  const [deliveriesHookId, setDeliveriesHookId] = useState<string | null>(null);
  const [deliveries, setDeliveries] = useState<WebhookDelivery[]>([]);

  const load = async () => {
    try {
      const res = await api.listWebhooks();
      setHooks(res.webhooks || []);
    } catch {
      // ignore
    }
  };

  useEffect(() => {
    void load();
  }, []);

  const handleCreate = async (e: React.FormEvent) => {
    e.preventDefault();
    try {
      await api.createWebhook({
        name: name.trim(),
        url: url.trim(),
        secret: secret.trim() || undefined,
        events,
        active: true,
      });
      setName('');
      setUrl('');
      setSecret('');
      toast('Webhook created', 'success');
      await load();
    } catch (err) {
      toast(err instanceof Error ? err.message : 'Failed to create webhook', 'error');
    }
  };

  const viewDeliveries = async (id: string) => {
    setDeliveriesHookId(id);
    try {
      const res = await api.listWebhookDeliveries(id);
      setDeliveries(res.deliveries || []);
    } catch {
      setDeliveries([]);
    }
  };

  return (
    <div className="space-y-5">
      <form onSubmit={handleCreate} className="space-y-3 rounded-2xl border border-subtle bg-elevated p-4">
        <h3 className="flex items-center gap-2 text-sm font-bold text-fg">
          <Webhook className="h-4 w-4 text-brand" /> Add Outbound Webhook (SSRF-Safe + HMAC-SHA256)
        </h3>
        <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
          <input className="input text-xs" placeholder="Webhook Name" value={name} onChange={(e) => setName(e.target.value)} required />
          <input type="url" className="input text-xs" placeholder="https://n8n.example.com/webhook/..." value={url} onChange={(e) => setUrl(e.target.value)} required />
          <input className="input font-mono text-xs" placeholder="HMAC Signing Secret (optional)" value={secret} onChange={(e) => setSecret(e.target.value)} />
        </div>
        <div className="flex flex-wrap gap-1.5">
          {WEBHOOK_EVENTS.map((ev) => {
            const on = events.includes(ev);
            return (
              <button
                key={ev}
                type="button"
                onClick={() => setEvents((p) => (on ? p.filter((x) => x !== ev) : [...p, ev]))}
                className={`rounded-lg border px-2.5 py-1 text-[11px] font-semibold ${
                  on ? 'border-brand bg-brand-soft text-brand-softText' : 'border-subtle bg-panel text-muted'
                }`}
              >
                {ev}
              </button>
            );
          })}
        </div>
        <button type="submit" className="btn-primary text-xs">
          <Plus className="h-3.5 w-3.5" /> Add Webhook
        </button>
      </form>

      <div className="space-y-2.5">
        {hooks.map((h) => (
          <div key={h.id} className="rounded-2xl border border-subtle bg-elevated p-4">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div>
                <p className="text-sm font-bold text-fg">{h.name}</p>
                <p className="font-mono text-xs text-muted">{h.url}</p>
                <p className="mt-1 text-[11px] text-muted">Events: {(h.events || []).join(', ')}</p>
              </div>
              <div className="flex items-center gap-1.5">
                <button
                  type="button"
                  onClick={async () => {
                    try {
                      const res = await api.testWebhook(h.id);
                      toast(
                        `Test delivered (HTTP ${res.delivery.status_code ?? '—'})`,
                        res.delivery.success ? 'success' : 'error'
                      );
                      if (deliveriesHookId === h.id) await viewDeliveries(h.id);
                    } catch (e) {
                      toast(e instanceof Error ? e.message : 'Test failed', 'error');
                    }
                  }}
                  className="btn-secondary px-2.5 py-1 text-xs"
                >
                  <Send className="h-3 w-3" /> Send Test
                </button>
                <button type="button" onClick={() => void viewDeliveries(h.id)} className="btn-secondary px-2.5 py-1 text-xs">
                  Deliveries
                </button>
                <button
                  type="button"
                  onClick={async () => {
                    await api.deleteWebhook(h.id);
                    await load();
                  }}
                  className="btn-danger px-2 py-1 text-xs"
                >
                  <Trash2 className="h-3.5 w-3.5" />
                </button>
              </div>
            </div>

            {deliveriesHookId === h.id && (
              <div className="mt-3 rounded-xl border border-hairline bg-panel p-3 text-xs">
                <p className="mb-2 font-bold text-fg">Recent Delivery Logs</p>
                {deliveries.length === 0 ? (
                  <p className="text-muted">No deliveries yet.</p>
                ) : (
                  <div className="space-y-1.5">
                    {deliveries.map((d) => (
                      <div key={d.id} className="flex flex-wrap items-center justify-between gap-2 rounded-lg bg-elevated px-2.5 py-1.5">
                        <span>
                          <strong className={d.success ? 'text-emerald-400' : 'text-red-400'}>
                            {d.status_code ?? 'ERR'}
                          </strong>{' '}
                          · {d.event_type}
                        </span>
                        <span className="text-muted">{formatShortDateTime(d.delivered_at)}</span>
                      </div>
                    ))}
                  </div>
                )}
              </div>
            )}
          </div>
        ))}
      </div>
    </div>
  );
}

/* ============================================================================
 * 3. ADMIN OPS & DIAGNOSTICS
 * ========================================================================== */
export function AdminOpsPanel() {
  const { user, announcements, refreshMe } = useAuth();
  const { toast } = useToast();
  const [data, setData] = useState<AdminOverview | null>(null);
  const [loading, setLoading] = useState(true);
  const [ticking, setTicking] = useState(false);

  const [annTitle, setAnnTitle] = useState('');
  const [annDesc, setAnnDesc] = useState('');
  const [annColor, setAnnColor] = useState<'INFO' | 'WARNING' | 'ERROR'>('INFO');

  const load = async () => {
    setLoading(true);
    try {
      const res = await api.getAdminOverview();
      setData(res);
    } catch (e) {
      toast(e instanceof Error ? e.message : 'Admin overview requires ADMIN+ role', 'error');
    } finally {
      setLoading(false);
    }
  };

  useEffect(() => {
    void load();
  }, []);

  const handleTick = async () => {
    setTicking(true);
    try {
      const res = await api.runSchedulerTick();
      toast(
        `Tick complete: ${res.claimed_posts} posts, ${res.processed_jobs} jobs, ${res.refreshed_tokens} tokens refreshed`,
        'success'
      );
      await load();
    } catch (e) {
      toast(e instanceof Error ? e.message : 'Scheduler tick failed', 'error');
    } finally {
      setTicking(false);
    }
  };

  const handleCreateAnnouncement = async (e: React.FormEvent) => {
    e.preventDefault();
    try {
      await api.createAnnouncement({ title: annTitle.trim(), description: annDesc.trim(), color: annColor });
      setAnnTitle('');
      setAnnDesc('');
      toast('Global announcement published', 'success');
      await refreshMe();
    } catch (err) {
      toast(err instanceof Error ? err.message : 'Failed to create announcement', 'error');
    }
  };

  return (
    <div className="space-y-5">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div>
          <h3 className="flex items-center gap-2 text-sm font-bold text-fg">
            <Activity className="h-4 w-4 text-brand" /> System Ops & Diagnostics Inspector
          </h3>
          <p className="text-xs text-muted">Inspect scheduler jobs, publishing execution traces, and security audit logs.</p>
        </div>
        <button type="button" disabled={ticking} onClick={() => void handleTick()} className="btn-primary text-xs">
          {ticking ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Play className="h-3.5 w-3.5" />}
          Run Scheduler Tick Now
        </button>
      </div>

      {loading ? (
        <div className="py-12 text-center text-xs text-muted">Loading admin telemetry...</div>
      ) : data ? (
        <>
          <div className="grid grid-cols-2 gap-3 sm:grid-cols-4">
            {Object.entries(data.stats || {}).map(([k, v]) => (
              <div key={k} className="rounded-xl border border-subtle bg-elevated p-3.5">
                <p className="text-[11px] uppercase tracking-wider text-muted">{k.replace(/_/g, ' ')}</p>
                <p className="mt-1 text-xl font-extrabold text-fg">{String(v)}</p>
              </div>
            ))}
          </div>

          <div className="grid grid-cols-1 gap-4 lg:grid-cols-2">
            {/* Execution Attempts */}
            <div className="rounded-2xl border border-subtle bg-elevated p-4">
              <h4 className="mb-2.5 text-xs font-bold uppercase text-muted">Recent Publish Execution Attempts</h4>
              <div className="max-h-60 space-y-1.5 overflow-y-auto text-xs">
                {(data.recent_attempts || []).length === 0 ? (
                  <p className="text-muted">No publish attempts yet.</p>
                ) : (
                  data.recent_attempts.map((a) => (
                    <div key={a.id} className="rounded-lg border border-hairline bg-panel p-2.5">
                      <div className="flex justify-between">
                        <span className="font-bold text-fg">
                          #{a.attempt_no} · {a.outcome}
                        </span>
                        <span className="text-muted">{formatShortDateTime(a.started_at)}</span>
                      </div>
                      {a.provider_message && <p className="mt-0.5 truncate text-muted">{a.provider_message}</p>}
                    </div>
                  ))
                )}
              </div>
            </div>

            {/* Job Queue */}
            <div className="rounded-2xl border border-subtle bg-elevated p-4">
              <h4 className="mb-2.5 text-xs font-bold uppercase text-muted">Recent Background Jobs</h4>
              <div className="max-h-60 space-y-1.5 overflow-y-auto text-xs">
                {(data.recent_jobs || []).length === 0 ? (
                  <p className="text-muted">No background jobs yet.</p>
                ) : (
                  data.recent_jobs.map((j) => (
                    <div key={j.id} className="flex items-center justify-between rounded-lg border border-hairline bg-panel p-2.5">
                      <div>
                        <p className="font-bold text-fg">{j.job_type}</p>
                        <p className="text-[11px] text-muted">
                          {j.status} · attempts: {j.attempts}
                        </p>
                      </div>
                      <span className="text-[11px] text-muted">{formatShortDateTime(j.run_at)}</span>
                    </div>
                  ))
                )}
              </div>
            </div>
          </div>

          {/* Audit Logs */}
          <div className="rounded-2xl border border-subtle bg-elevated p-4">
            <h4 className="mb-2.5 flex items-center gap-1.5 text-xs font-bold uppercase text-muted">
              <Shield className="h-3.5 w-3.5" /> Audit Logs
            </h4>
            <div className="max-h-56 space-y-1.5 overflow-y-auto text-xs">
              {(data.recent_audit_logs || []).length === 0 ? (
                <p className="text-muted">No audit logs recorded yet.</p>
              ) : (
                data.recent_audit_logs.map((l) => (
                  <div key={l.id} className="flex flex-wrap items-center justify-between gap-2 rounded-lg bg-panel px-3 py-2">
                    <span>
                      <strong className="text-fg">{l.action}</strong>{' '}
                      <span className="text-muted">on {l.target_type}</span>
                    </span>
                    <span className="text-muted">{formatShortDateTime(l.created_at)}</span>
                  </div>
                ))
              )}
            </div>
          </div>
        </>
      ) : null}

      {/* SuperAdmin Global Announcements */}
      {user?.is_super_admin && (
        <div className="rounded-2xl border border-subtle bg-elevated p-4">
          <h4 className="mb-3 flex items-center gap-1.5 text-sm font-bold text-fg">
            <Megaphone className="h-4 w-4 text-brand" /> Global Announcements (SuperAdmin)
          </h4>
          <form onSubmit={handleCreateAnnouncement} className="grid grid-cols-1 gap-2 sm:grid-cols-4">
            <input className="input text-xs" placeholder="Title" value={annTitle} onChange={(e) => setAnnTitle(e.target.value)} required />
            <input className="input text-xs sm:col-span-2" placeholder="Banner description..." value={annDesc} onChange={(e) => setAnnDesc(e.target.value)} required />
            <div className="flex gap-1.5">
              <select className="input flex-1 text-xs" value={annColor} onChange={(e) => setAnnColor(e.target.value as typeof annColor)}>
                <option value="INFO">INFO</option>
                <option value="WARNING">WARNING</option>
                <option value="ERROR">ERROR</option>
              </select>
              <button type="submit" className="btn-primary text-xs">Post</button>
            </div>
          </form>
          {announcements.length > 0 && (
            <div className="mt-3 space-y-1.5">
              {announcements.map((a) => (
                <div key={a.id} className="flex items-center justify-between rounded-lg bg-panel px-3 py-2 text-xs">
                  <span><strong>{a.title}:</strong> {a.description}</span>
                  <button
                    type="button"
                    onClick={async () => {
                      await api.deleteAnnouncement(a.id);
                      await refreshMe();
                      toast('Announcement removed', 'success');
                    }}
                    className="text-red-400 hover:underline"
                  >
                    Delete
                  </button>
                </div>
              ))}
            </div>
          )}
        </div>
      )}
    </div>
  );
}

/* Permanent Facebook connection via Meta System User token (never expires). */
export function FacebookPermanentPanel() {
  const { toast } = useToast();
  const [token, setToken] = useState('');
  const [busy, setBusy] = useState(false);
  const submit = async () => {
    if (!token.trim()) return;
    setBusy(true);
    try {
      const res = await api.facebookSystemUserToken(token.trim());
      toast(res.message, 'success');
      setToken('');
    } catch (e) {
      toast(e instanceof Error ? e.message : 'Token validation failed', 'error');
    } finally {
      setBusy(false);
    }
  };
  return (
    <div className="rounded-2xl border border-subtle bg-panel p-5 space-y-3">
      <h3 className="text-sm font-bold text-fg flex items-center gap-2"><Shield className="h-4 w-4" /> Facebook Permanent Connection (System User Token)</h3>
      <ol className="list-decimal ml-5 text-xs text-muted space-y-1">
        <li>Meta Business Settings (business.facebook.com/settings) → Users → System Users → Add (Admin).</li>
        <li>Assign assets: your Pages (Timeless Heritage, Hello Pets BD, Pet Circle, Pet Supermarket, PawVibe) with full control, and assign the postiz-my app.</li>
        <li>Generate token: select the postiz-my app, expiry <b>Never</b>, permissions pages_manage_posts, pages_read_engagement, pages_show_list, business_management.</li>
        <li>Paste the token below. It is validated, each Page gets its own permanent Page token (encrypted), and the System User token itself is not stored.</li>
      </ol>
      <div className="flex gap-2">
        <input type="password" value={token} onChange={(e) => setToken(e.target.value)} placeholder="Paste System User token" className="flex-1 rounded-lg border border-subtle bg-canvas px-3 py-2 text-xs text-fg" autoComplete="off" />
        <button type="button" onClick={submit} disabled={busy || !token.trim()} className="btn-primary text-xs px-4">
          {busy ? 'Checking…' : 'Connect permanently'}
        </button>
      </div>
      <p className="text-[11px] text-muted">Never paste this token in chat. Normal Facebook reconnect above keeps working as a fallback.</p>
    </div>
  );
}
