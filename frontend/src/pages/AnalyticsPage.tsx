import React, { useCallback, useEffect, useState } from 'react';
import {
  BarChart3,
  Download,
  ExternalLink,
  Eye,
  Heart,
  Info,
  Loader2,
  RefreshCw,
  TrendingUp,
  Users,
} from 'lucide-react';
import { PlatformBadge } from '../components/PlatformBadge';
import { useAuth } from '../context/AuthContext';
import { useToast } from '../context/ToastContext';
import { api } from '../lib/api';
import { CHART_COLORS, formatShortDateTime, getPlatformVisual } from '../lib/platforms';
import type { AnalyticsOverview, Integration, ProviderCapabilities } from '../types/api';

const DAYS_LABELS = ['Sun', 'Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat'];

export function AnalyticsPage() {
  const { org } = useAuth();
  const { toast } = useToast();

  const [days, setDays] = useState<7 | 30 | 90>(30);
  const [integrationId, setIntegrationId] = useState<string>('');
  const [integrations, setIntegrations] = useState<Integration[]>([]);
  const [providers, setProviders] = useState<ProviderCapabilities[]>([]);
  const [data, setData] = useState<AnalyticsOverview | null>(null);
  const [loading, setLoading] = useState(true);
  const [syncing, setSyncing] = useState(false);

  const load = useCallback(async () => {
    setLoading(true);
    try {
      const [ovRes, chRes, provRes] = await Promise.allSettled([
        api.getAnalyticsOverview(days, integrationId || undefined),
        api.listIntegrations(),
        api.listProviders(),
      ]);
      if (ovRes.status === 'fulfilled') setData(ovRes.value);
      if (chRes.status === 'fulfilled') setIntegrations(chRes.value.integrations || []);
      if (provRes.status === 'fulfilled') setProviders(provRes.value.providers || []);
    } catch (e) {
      toast(e instanceof Error ? e.message : 'Failed to load analytics', 'error');
    } finally {
      setLoading(false);
    }
  }, [days, integrationId, toast]);

  useEffect(() => {
    void load();
  }, [load, org?.id]);

  const selectedCh = integrations.find((i) => i.id === integrationId);
  const selectedCaps = selectedCh ? providers.find((p) => p.identifier === selectedCh.provider_id) : undefined;
  const noAnalyticsApi = selectedCaps && !selectedCaps.supports_account_analytics && !selectedCaps.supports_post_analytics;

  const handleSync = async () => {
    const targetId = integrationId || integrations[0]?.id;
    if (!targetId) {
      toast('Connect a channel first to sync analytics', 'warning');
      return;
    }
    setSyncing(true);
    try {
      const res = await api.syncAnalytics(targetId);
      toast(`Synced ${res.synced_snapshots} snapshot(s)`, 'success');
      await load();
    } catch (e) {
      toast(e instanceof Error ? e.message : 'Analytics sync failed', 'error');
    } finally {
      setSyncing(false);
    }
  };

  const summary = data?.summary ?? { impressions: 0, reach: 0, engagements: 0, followers: 0 };
  const series = data?.series ?? [];
  const byPlatform = data?.by_platform ?? [];
  const topPosts = data?.top_posts ?? [];
  const heatmap = data?.heatmap ?? [];

  // SVG Area Trend Chart Geometry
  const maxImp = Math.max(1, ...series.map((s) => Math.max(s.impressions, s.reach, s.engagements)));
  const svgW = 720;
  const svgH = 210;
  const padX = 28;
  const padY = 18;
  const toPoint = (idx: number, val: number) => {
    const x =
      series.length <= 1
        ? padX
        : padX + (idx / (series.length - 1)) * (svgW - padX * 2);
    const y = svgH - padY - (val / maxImp) * (svgH - padY * 2);
    return `${x.toFixed(1)},${y.toFixed(1)}`;
  };
  const buildPolyline = (key: 'impressions' | 'reach' | 'engagements') =>
    series.map((s, i) => toPoint(i, s[key] || 0)).join(' ');
  const buildArea = (key: 'impressions' | 'reach' | 'engagements') => {
    if (series.length === 0) return '';
    const line = buildPolyline(key);
    return `${padX},${svgH - padY} ${line} ${svgW - padX},${svgH - padY}`;
  };

  const maxPlatVal = Math.max(1, ...byPlatform.map((p) => p.impressions || p.engagements || 1));
  const maxHeat = Math.max(1, ...heatmap.map((h) => h.score || 0));
  const heatLookup = new Map(heatmap.map((h) => [`${h.day}-${h.hour}`, h.score]));

  return (
    <div className="mx-auto max-w-6xl space-y-6 p-4 lg:p-6">
      {/* Controls Bar */}
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="flex flex-wrap items-center gap-2">
          <select
            className="input w-52 py-1.5 text-xs"
            value={integrationId}
            onChange={(e) => setIntegrationId(e.target.value)}
          >
            <option value="">All Connected Channels</option>
            {integrations.map((ch) => (
              <option key={ch.id} value={ch.id}>
                {ch.custom_name || ch.name} ({ch.provider_id})
              </option>
            ))}
          </select>

          <div className="inline-flex rounded-lg border border-subtle bg-elevated p-0.5 text-xs">
            {([7, 30, 90] as const).map((d) => (
              <button
                key={d}
                type="button"
                onClick={() => setDays(d)}
                className={`rounded-md px-3 py-1 font-semibold transition ${
                  days === d ? 'bg-brand text-white' : 'text-muted hover:text-fg'
                }`}
              >
                {d}d
              </button>
            ))}
          </div>
        </div>

        <div className="flex items-center gap-2">
          <button type="button" disabled={syncing} onClick={() => void handleSync()} className="btn-secondary py-1.5 text-xs">
            <RefreshCw className={`h-3.5 w-3.5 ${syncing ? 'animate-spin' : ''}`} /> Sync Now
          </button>
          <button
            type="button"
            onClick={() =>
              void api
                .exportAnalyticsCsv(days)
                .then(() => toast('Analytics CSV exported', 'success'))
                .catch((e) => toast(e instanceof Error ? e.message : 'Export failed', 'error'))
            }
            className="btn-primary py-1.5 text-xs"
          >
            <Download className="h-3.5 w-3.5" /> Export CSV
          </button>
        </div>
      </div>

      {/* Honest Platform Capability Notice */}
      {noAnalyticsApi && selectedCaps && (
        <div className="flex items-start gap-2.5 rounded-xl border border-amber-500/30 bg-amber-500/10 p-4 text-xs text-amber-300">
          <Info className="mt-0.5 h-4 w-4 shrink-0" />
          <div>
            <p className="font-bold">{selectedCaps.display_name} does not provide an official Analytics API</p>
            <p className="mt-0.5">
              Rather than fabricating metrics, postiz-my honestly reports zero platform snapshots for{' '}
              {selectedCaps.display_name}. Built-in short-link clicks (<code>/s/:code</code>) are still tracked in
              Settings → Short Links.
            </p>
          </div>
        </div>
      )}

      {loading ? (
        <div className="flex items-center justify-center py-20 text-muted">
          <Loader2 className="mr-2 h-5 w-5 animate-spin" /> Loading historical snapshots...
        </div>
      ) : (
        <>
          {/* 4 KPI Stat Cards */}
          <div className="grid grid-cols-2 gap-3 lg:grid-cols-4">
            {[
              { label: 'Impressions', value: summary.impressions, icon: Eye, color: CHART_COLORS[0] },
              { label: 'Reach', value: summary.reach, icon: TrendingUp, color: CHART_COLORS[2] },
              { label: 'Engagements', value: summary.engagements, icon: Heart, color: CHART_COLORS[4] },
              { label: 'Followers', value: summary.followers, icon: Users, color: CHART_COLORS[1] },
            ].map((kpi) => {
              const Icon = kpi.icon;
              return (
                <div key={kpi.label} className="rounded-2xl border border-subtle bg-elevated p-4">
                  <div className="flex items-center justify-between">
                    <span className="text-xs font-semibold text-muted">{kpi.label}</span>
                    <span
                      className="flex h-8 w-8 items-center justify-center rounded-lg text-white"
                      style={{ backgroundColor: `${kpi.color}22`, color: kpi.color }}
                    >
                      <Icon className="h-4 w-4" />
                    </span>
                  </div>
                  <p className="mt-2.5 text-2xl font-extrabold tracking-tight text-fg">
                    {(kpi.value || 0).toLocaleString()}
                  </p>
                  <p className="mt-0.5 text-[11px] text-muted">Last {days} days</p>
                </div>
              );
            })}
          </div>

          {/* Trend Area Chart + Platform Breakdown */}
          <div className="grid grid-cols-1 gap-4 lg:grid-cols-12">
            <div className="rounded-2xl border border-subtle bg-elevated p-4 lg:col-span-8">
              <div className="mb-3 flex flex-wrap items-center justify-between gap-2">
                <h3 className="text-sm font-bold text-fg">Performance Trend</h3>
                <div className="flex items-center gap-3 text-[11px] text-muted">
                  <span className="inline-flex items-center gap-1">
                    <span className="h-2 w-2 rounded-full" style={{ backgroundColor: CHART_COLORS[0] }} /> Impressions
                  </span>
                  <span className="inline-flex items-center gap-1">
                    <span className="h-2 w-2 rounded-full" style={{ backgroundColor: CHART_COLORS[2] }} /> Reach
                  </span>
                  <span className="inline-flex items-center gap-1">
                    <span className="h-2 w-2 rounded-full" style={{ backgroundColor: CHART_COLORS[4] }} /> Engagements
                  </span>
                </div>
              </div>
              {series.length === 0 ? (
                <div className="flex h-48 flex-col items-center justify-center text-center text-xs text-muted">
                  <BarChart3 className="mb-2 h-7 w-7 opacity-50" />
                  <p>No daily analytics snapshots collected yet. Publish posts or click "Sync Now".</p>
                </div>
              ) : (
                <svg viewBox={`0 0 ${svgW} ${svgH}`} className="h-52 w-full">
                  <defs>
                    <linearGradient id="impGrad" x1="0" y1="0" x2="0" y2="1">
                      <stop offset="0%" stopColor={CHART_COLORS[0]} stopOpacity="0.32" />
                      <stop offset="100%" stopColor={CHART_COLORS[0]} stopOpacity="0.0" />
                    </linearGradient>
                  </defs>
                  {[0.25, 0.5, 0.75, 1].map((frac) => {
                    const y = svgH - padY - frac * (svgH - padY * 2);
                    return (
                      <line
                        key={frac}
                        x1={padX}
                        x2={svgW - padX}
                        y1={y}
                        y2={y}
                        stroke="currentColor"
                        strokeOpacity="0.08"
                      />
                    );
                  })}
                  <polygon points={buildArea('impressions')} fill="url(#impGrad)" />
                  <polyline
                    fill="none"
                    stroke={CHART_COLORS[0]}
                    strokeWidth="2.5"
                    strokeLinejoin="round"
                    points={buildPolyline('impressions')}
                  />
                  <polyline
                    fill="none"
                    stroke={CHART_COLORS[2]}
                    strokeWidth="2"
                    strokeLinejoin="round"
                    points={buildPolyline('reach')}
                  />
                  <polyline
                    fill="none"
                    stroke={CHART_COLORS[4]}
                    strokeWidth="2"
                    strokeLinejoin="round"
                    points={buildPolyline('engagements')}
                  />
                </svg>
              )}
            </div>

            {/* Platform Breakdown Bars */}
            <div className="rounded-2xl border border-subtle bg-elevated p-4 lg:col-span-4">
              <h3 className="mb-3 text-sm font-bold text-fg">Platform Breakdown</h3>
              {byPlatform.length === 0 ? (
                <p className="py-12 text-center text-xs text-muted">No platform metrics recorded in this window.</p>
              ) : (
                <div className="space-y-3">
                  {byPlatform.map((p, idx) => {
                    const vis = getPlatformVisual(p.provider_id);
                    const pct = Math.max(6, Math.round(((p.impressions || p.engagements || 0) / maxPlatVal) * 100));
                    const barColor = CHART_COLORS[idx % CHART_COLORS.length];
                    return (
                      <div key={p.provider_id}>
                        <div className="mb-1 flex items-center justify-between text-xs">
                          <span className="font-semibold text-fg">{vis.label}</span>
                          <span className="text-muted">{(p.impressions || 0).toLocaleString()} imp</span>
                        </div>
                        <div className="h-2 overflow-hidden rounded-full bg-panel">
                          <div className="h-full rounded-full" style={{ width: `${pct}%`, backgroundColor: barColor }} />
                        </div>
                      </div>
                    );
                  })}
                </div>
              )}
            </div>
          </div>

          {/* Best-Time-to-Post Heatmap */}
          <div className="rounded-2xl border border-subtle bg-elevated p-4">
            <div className="mb-3 flex items-center justify-between">
              <div>
                <h3 className="text-sm font-bold text-fg">Best-Time-to-Post Heatmap</h3>
                <p className="text-[11px] text-muted">Engagement intensity by weekday & hour (UTC).</p>
              </div>
            </div>
            <div className="overflow-x-auto">
              <div className="min-w-[600px] space-y-1">
                <div className="grid grid-cols-[44px_repeat(24,1fr)] gap-1 text-center text-[9px] text-muted">
                  <div />
                  {Array.from({ length: 24 }, (_, h) => (
                    <div key={h}>{h % 3 === 0 ? `${h}h` : ''}</div>
                  ))}
                </div>
                {DAYS_LABELS.map((dayLabel, dayIdx) => (
                  <div key={dayLabel} className="grid grid-cols-[44px_repeat(24,1fr)] items-center gap-1">
                    <span className="text-[10px] font-semibold text-muted">{dayLabel}</span>
                    {Array.from({ length: 24 }, (_, h) => {
                      const score = heatLookup.get(`${dayIdx}-${h}`) || 0;
                      const alpha = score === 0 ? 0.06 : Math.min(1, 0.2 + (score / maxHeat) * 0.8);
                      return (
                        <div
                          key={h}
                          title={`${dayLabel} ${String(h).padStart(2, '0')}:00 — score ${score}`}
                          className="h-5 rounded"
                          style={{ backgroundColor: `rgba(97, 43, 211, ${alpha})` }}
                        />
                      );
                    })}
                  </div>
                ))}
              </div>
            </div>
          </div>

          {/* Top Posts Table */}
          <div className="rounded-2xl border border-subtle bg-elevated p-4">
            <h3 className="mb-3 text-sm font-bold text-fg">Top Performing Posts</h3>
            {topPosts.length === 0 ? (
              <p className="py-8 text-center text-xs text-muted">Publish posts to see top performers ranked here.</p>
            ) : (
              <div className="overflow-x-auto">
                <table className="w-full text-left text-xs">
                  <thead className="border-b border-hairline text-[11px] text-muted">
                    <tr>
                      <th className="py-2 pr-3">Platform</th>
                      <th className="py-2 pr-3">Content</th>
                      <th className="py-2 pr-3">Published</th>
                      <th className="py-2 pr-3 text-right">Impressions</th>
                      <th className="py-2 pr-3 text-right">Engagements</th>
                      <th className="py-2 text-right">Link</th>
                    </tr>
                  </thead>
                  <tbody className="divide-y divide-hairline">
                    {topPosts.map((tp) => (
                      <tr key={tp.post_id}>
                        <td className="py-2.5 pr-3">
                          <PlatformBadge providerId={tp.provider_id} size="xs" showLabel />
                        </td>
                        <td className="max-w-xs truncate py-2.5 pr-3 text-fg">{tp.content}</td>
                        <td className="whitespace-nowrap py-2.5 pr-3 text-muted">
                          {tp.published_at ? formatShortDateTime(tp.published_at) : '—'}
                        </td>
                        <td className="py-2.5 pr-3 text-right font-semibold text-fg">
                          {(tp.impressions || 0).toLocaleString()}
                        </td>
                        <td className="py-2.5 pr-3 text-right font-semibold text-emerald-400">
                          {(tp.engagements || 0).toLocaleString()}
                        </td>
                        <td className="py-2.5 text-right">
                          {tp.release_url ? (
                            <a
                              href={tp.release_url}
                              target="_blank"
                              rel="noreferrer"
                              className="inline-flex text-brand-softText hover:underline"
                            >
                              <ExternalLink className="h-3.5 w-3.5" />
                            </a>
                          ) : (
                            '—'
                          )}
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            )}
          </div>
        </>
      )}
    </div>
  );
}
