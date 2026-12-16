import React, { useCallback, useEffect, useState } from 'react';
import {
  Loader2,
  MessageCircle,
  Pause,
  Play,
  Plus,
  Repeat,
  Rss,
  Shuffle,
  Trash2,
  Zap,
} from 'lucide-react';
import { PlatformBadge } from '../components/PlatformBadge';
import { useAuth } from '../context/AuthContext';
import { useToast } from '../context/ToastContext';
import { api } from '../lib/api';
import { detectBrowserTimezone, formatMinutesAsHHMM, formatShortDateTime, parseHHMMToMinutes } from '../lib/platforms';
import type {
  AutomationRule,
  AutomationRun,
  AutoPostFeed,
  EvergreenQueue,
  Integration,
  PlugConfig,
} from '../types/api';

type AutoTab = 'rss' | 'evergreen' | 'dm' | 'plugs';

export function AutomationsPage() {
  const { user, org } = useAuth();
  const { toast } = useToast();

  const [tab, setTab] = useState<AutoTab>('rss');
  const [integrations, setIntegrations] = useState<Integration[]>([]);
  const [autoposts, setAutoposts] = useState<AutoPostFeed[]>([]);
  const [evergreens, setEvergreens] = useState<EvergreenQueue[]>([]);
  const [automations, setAutomations] = useState<AutomationRule[]>([]);
  const [plugs, setPlugs] = useState<PlugConfig[]>([]);
  const [loading, setLoading] = useState(true);

  // RSS Form
  const [rssTitle, setRssTitle] = useState('');
  const [rssUrl, setRssUrl] = useState('');
  const [rssTemplate, setRssTemplate] = useState('{{title}} {{url}}');
  const [rssInclude, setRssInclude] = useState('');
  const [rssExclude, setRssExclude] = useState('');
  const [rssMaxDay, setRssMaxDay] = useState(3);
  const [rssState, setRssState] = useState<'QUEUE' | 'DRAFT' | 'PENDING_APPROVAL'>('QUEUE');
  const [rssChannels, setRssChannels] = useState<string[]>([]);
  const [rssPreview, setRssPreview] = useState<Array<{ title: string; link: string }>>([]);
  const [rssTesting, setRssTesting] = useState(false);

  // Evergreen Form
  const [egName, setEgName] = useState('');
  const [egSlots, setEgSlots] = useState<number[]>([540, 900]);
  const [egSlotTime, setEgSlotTime] = useState('12:00');
  const [egShuffle, setEgShuffle] = useState(true);

  // Comment-to-DM Form
  const [dmName, setDmName] = useState('');
  const [dmPlatform, setDmPlatform] = useState('instagram');
  const [dmKeywords, setDmKeywords] = useState('guide, link');
  const [dmExclude, setDmExclude] = useState('spam');
  const [dmReply, setDmReply] = useState('Sent it to your DMs!');
  const [dmMessage, setDmMessage] = useState('Hey! Here is the link you requested: https://...');
  const [dmChannels, setDmChannels] = useState<string[]>([]);
  const [runsModalRuleId, setRunsModalRuleId] = useState<string | null>(null);
  const [runsList, setRunsList] = useState<AutomationRun[]>([]);

  // Plugs Form
  const [plugChannelId, setPlugChannelId] = useState('');
  const [plugType, setPlugType] = useState('auto_plug');
  const [plugThreshold, setPlugThreshold] = useState(25);
  const [plugMessage, setPlugMessage] = useState('Check out our newsletter here!');

  const load = useCallback(async () => {
    setLoading(true);
    try {
      const [chRes, rssRes, egRes, dmRes, plugRes] = await Promise.allSettled([
        api.listIntegrations(),
        api.listAutoPosts(),
        api.listEvergreen(),
        api.listAutomations(),
        api.listPlugs(),
      ]);
      if (chRes.status === 'fulfilled') setIntegrations(chRes.value.integrations || []);
      if (rssRes.status === 'fulfilled') setAutoposts(rssRes.value.autoposts || []);
      if (egRes.status === 'fulfilled') setEvergreens(egRes.value.queues || []);
      if (dmRes.status === 'fulfilled') setAutomations(dmRes.value.automations || []);
      if (plugRes.status === 'fulfilled') setPlugs(plugRes.value.plugs || []);
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    void load();
  }, [load, org?.id]);

  const handleTestRss = async () => {
    if (!rssUrl.trim()) return;
    setRssTesting(true);
    try {
      const res = await api.testAutoPostFeed(rssUrl.trim());
      setRssPreview(res.items || []);
      toast(`Found ${(res.items || []).length} items in feed`, 'success');
    } catch (e) {
      toast(e instanceof Error ? e.message : 'Feed test failed', 'error');
    } finally {
      setRssTesting(false);
    }
  };

  const handleCreateRss = async (e: React.FormEvent) => {
    e.preventDefault();
    try {
      await api.createAutoPost({
        title: rssTitle.trim(),
        feed_url: rssUrl.trim(),
        template: rssTemplate.trim() || undefined,
        include_keywords: rssInclude.split(',').map((s) => s.trim()).filter(Boolean),
        exclude_keywords: rssExclude.split(',').map((s) => s.trim()).filter(Boolean),
        max_per_day: rssMaxDay,
        target_state: rssState,
        integration_ids: rssChannels,
        active: true,
      });
      setRssTitle('');
      setRssUrl('');
      setRssPreview([]);
      toast('RSS Auto-Post feed created', 'success');
      await load();
    } catch (err) {
      toast(err instanceof Error ? err.message : 'Failed to create RSS feed', 'error');
    }
  };

  const handleCreateEvergreen = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!egName.trim()) return;
    try {
      await api.createEvergreen({
        name: egName.trim(),
        schedule_slots: egSlots.map((time) => ({ time })),
        timezone_name: user?.timezone_name || detectBrowserTimezone(),
        shuffle: egShuffle,
      });
      setEgName('');
      toast('Evergreen queue created', 'success');
      await load();
    } catch (err) {
      toast(err instanceof Error ? err.message : 'Failed to create evergreen queue', 'error');
    }
  };

  const handleCreateDmRule = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!dmName.trim()) return;
    try {
      await api.createAutomation({
        name: dmName.trim(),
        platform: dmPlatform,
        trigger: {
          match: 'any',
          keywords: dmKeywords.split(',').map((s) => s.trim()).filter(Boolean),
          exclude: dmExclude.split(',').map((s) => s.trim()).filter(Boolean),
        },
        reply: dmReply.trim() ? [dmReply.trim()] : [],
        dm: dmMessage.trim() ? [dmMessage.trim()] : [],
        channel_ids: dmChannels,
        active: true,
      });
      setDmName('');
      toast('Comment-to-DM automation created', 'success');
      await load();
    } catch (err) {
      toast(err instanceof Error ? err.message : 'Failed to create automation', 'error');
    }
  };

  const handleCreatePlug = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!plugChannelId) {
      toast('Select a channel for this plug', 'warning');
      return;
    }
    try {
      await api.createPlug({
        integration_id: plugChannelId,
        plug_type: plugType,
        config: { min_likes: plugThreshold, reply_text: plugMessage },
        active: true,
      });
      toast('Engagement plug saved', 'success');
      await load();
    } catch (err) {
      toast(err instanceof Error ? err.message : 'Failed to save plug', 'error');
    }
  };

  const openRuns = async (id: string) => {
    setRunsModalRuleId(id);
    try {
      const res = await api.listAutomationRuns(id);
      setRunsList(res.runs || []);
    } catch {
      setRunsList([]);
    }
  };

  return (
    <div className="mx-auto max-w-6xl space-y-5 p-4 lg:p-6">
      {/* Tabs */}
      <div className="flex flex-wrap gap-2 border-b border-hairline pb-3">
        {[
          { id: 'rss', label: 'RSS / Atom Auto-Post', icon: Rss },
          { id: 'evergreen', label: 'Evergreen Queues', icon: Repeat },
          { id: 'dm', label: 'Comment-to-DM', icon: MessageCircle },
          { id: 'plugs', label: 'Engagement Plugs', icon: Zap },
        ].map((t) => {
          const Icon = t.icon;
          return (
            <button
              key={t.id}
              type="button"
              onClick={() => setTab(t.id as AutoTab)}
              className={`inline-flex items-center gap-2 rounded-xl px-3.5 py-2 text-xs font-semibold transition ${
                tab === t.id
                  ? 'bg-brand text-white'
                  : 'border border-subtle bg-elevated text-muted hover:text-fg'
              }`}
            >
              <Icon className="h-3.5 w-3.5" /> {t.label}
            </button>
          );
        })}
      </div>

      {loading ? (
        <div className="flex items-center justify-center py-16 text-muted">
          <Loader2 className="mr-2 h-5 w-5 animate-spin" /> Loading automations...
        </div>
      ) : tab === 'rss' ? (
        <div className="grid grid-cols-1 gap-5 lg:grid-cols-12">
          <form onSubmit={handleCreateRss} className="space-y-3 rounded-2xl border border-subtle bg-elevated p-4 lg:col-span-5">
            <h3 className="text-sm font-bold text-fg">Add RSS / Atom Feed</h3>
            <input className="input text-xs" placeholder="Feed Name (e.g. Engineering Blog)" value={rssTitle} onChange={(e) => setRssTitle(e.target.value)} required />
            <div className="flex gap-1.5">
              <input type="url" className="input flex-1 text-xs" placeholder="https://blog.example.com/rss.xml" value={rssUrl} onChange={(e) => setRssUrl(e.target.value)} required />
              <button type="button" disabled={rssTesting} onClick={() => void handleTestRss()} className="btn-secondary shrink-0 text-xs">
                {rssTesting ? '...' : 'Test Feed'}
              </button>
            </div>
            {rssPreview.length > 0 && (
              <div className="max-h-32 space-y-1 overflow-y-auto rounded-xl border border-brand/30 bg-panel p-2.5 text-[11px]">
                <p className="font-bold text-brand-softText">Live Feed Preview ({rssPreview.length} items)</p>
                {rssPreview.slice(0, 4).map((item, i) => (
                  <p key={i} className="truncate text-fg">• {item.title}</p>
                ))}
              </div>
            )}
            <input className="input text-xs" placeholder="Caption template ({{title}} {{url}})" value={rssTemplate} onChange={(e) => setRssTemplate(e.target.value)} />
            <div className="grid grid-cols-2 gap-2">
              <input className="input text-xs" placeholder="Include keywords (csv)" value={rssInclude} onChange={(e) => setRssInclude(e.target.value)} />
              <input className="input text-xs" placeholder="Exclude keywords (csv)" value={rssExclude} onChange={(e) => setRssExclude(e.target.value)} />
            </div>
            <div className="grid grid-cols-2 gap-2">
              <div>
                <label className="mb-1 block text-[11px] text-muted">Max posts / day</label>
                <input type="number" min={1} max={50} className="input text-xs" value={rssMaxDay} onChange={(e) => setRssMaxDay(Number(e.target.value) || 3)} />
              </div>
              <div>
                <label className="mb-1 block text-[11px] text-muted">Landing state</label>
                <select className="input text-xs" value={rssState} onChange={(e) => setRssState(e.target.value as typeof rssState)}>
                  <option value="QUEUE">QUEUE (Auto-schedule)</option>
                  <option value="DRAFT">DRAFT</option>
                  <option value="PENDING_APPROVAL">PENDING_APPROVAL</option>
                </select>
              </div>
            </div>
            <div>
              <label className="mb-1 block text-[11px] text-muted">Target Channels</label>
              <div className="flex flex-wrap gap-1.5">
                {integrations.map((ch) => {
                  const picked = rssChannels.includes(ch.id);
                  return (
                    <button
                      key={ch.id}
                      type="button"
                      onClick={() => setRssChannels((p) => (picked ? p.filter((x) => x !== ch.id) : [...p, ch.id]))}
                      className={`rounded-lg border px-2 py-1 text-[11px] ${
                        picked ? 'border-brand bg-brand-soft text-brand-softText' : 'border-subtle bg-panel text-muted'
                      }`}
                    >
                      {ch.custom_name || ch.name}
                    </button>
                  );
                })}
              </div>
            </div>
            <button type="submit" className="btn-primary w-full text-xs">
              <Plus className="h-3.5 w-3.5" /> Save RSS Feed
            </button>
          </form>

          <div className="space-y-3 lg:col-span-7">
            {autoposts.length === 0 ? (
              <div className="rounded-2xl border border-dashed border-subtle p-10 text-center text-xs text-muted">
                No RSS / Atom feeds configured yet.
              </div>
            ) : (
              autoposts.map((ap) => (
                <div key={ap.id} className="rounded-2xl border border-subtle bg-elevated p-4">
                  <div className="flex flex-wrap items-start justify-between gap-2">
                    <div className="min-w-0 flex-1">
                      <p className="text-sm font-bold text-fg">{ap.title}</p>
                      <p className="truncate text-xs text-muted">{ap.feed_url}</p>
                      <p className="mt-1 text-[11px] text-muted">
                        Target: <strong>{ap.target_state}</strong> · Cap: {ap.max_per_day}/day
                        {ap.last_checked_at ? ` · Last checked ${formatShortDateTime(ap.last_checked_at)}` : ''}
                      </p>
                      {ap.last_error && <p className="mt-1 text-[11px] text-red-400">{ap.last_error}</p>}
                    </div>
                    <div className="flex items-center gap-1.5">
                      <button
                        type="button"
                        onClick={async () => {
                          try {
                            const r = await api.runAutoPostNow(ap.id);
                            toast(`Feed polled: ${r.created_posts} new post(s) created`, 'success');
                            await load();
                          } catch (e) {
                            toast(e instanceof Error ? e.message : 'Run failed', 'error');
                          }
                        }}
                        className="btn-secondary px-2.5 py-1 text-xs"
                      >
                        <Play className="h-3 w-3" /> Run Now
                      </button>
                      <button
                        type="button"
                        onClick={async () => {
                          await api.deleteAutoPost(ap.id);
                          toast('Feed deleted', 'success');
                          await load();
                        }}
                        className="btn-danger px-2 py-1 text-xs"
                      >
                        <Trash2 className="h-3.5 w-3.5" />
                      </button>
                    </div>
                  </div>
                </div>
              ))
            )}
          </div>
        </div>
      ) : tab === 'evergreen' ? (
        <div className="grid grid-cols-1 gap-5 lg:grid-cols-12">
          <form onSubmit={handleCreateEvergreen} className="space-y-3 rounded-2xl border border-subtle bg-elevated p-4 lg:col-span-5">
            <h3 className="text-sm font-bold text-fg">Create Evergreen Queue</h3>
            <input className="input text-xs" placeholder="Queue Name (e.g. Weekly Tips)" value={egName} onChange={(e) => setEgName(e.target.value)} required />
            <div>
              <label className="mb-1 block text-[11px] text-muted">Time Slots</label>
              <div className="mb-2 flex flex-wrap gap-1.5">
                {egSlots.map((m) => (
                  <span key={m} className="inline-flex items-center gap-1 rounded-lg bg-panel px-2 py-1 text-xs text-fg">
                    {formatMinutesAsHHMM(m)}
                    <button type="button" onClick={() => setEgSlots((p) => p.filter((x) => x !== m))} className="text-muted hover:text-red-400">×</button>
                  </span>
                ))}
              </div>
              <div className="flex gap-2">
                <input type="time" className="input w-32 text-xs" value={egSlotTime} onChange={(e) => setEgSlotTime(e.target.value)} />
                <button
                  type="button"
                  onClick={() => {
                    const m = parseHHMMToMinutes(egSlotTime);
                    if (!egSlots.includes(m)) setEgSlots((p) => [...p, m].sort((a, b) => a - b));
                  }}
                  className="btn-secondary text-xs"
                >
                  Add Slot
                </button>
              </div>
            </div>
            <label className="flex items-center gap-2 text-xs text-fg">
              <input type="checkbox" checked={egShuffle} onChange={(e) => setEgShuffle(e.target.checked)} className="h-4 w-4 accent-brand" />
              Shuffle recycled posts
            </label>
            <button type="submit" className="btn-primary w-full text-xs">
              <Plus className="h-3.5 w-3.5" /> Create Queue
            </button>
          </form>

          <div className="space-y-3 lg:col-span-7">
            {evergreens.length === 0 ? (
              <div className="rounded-2xl border border-dashed border-subtle p-10 text-center text-xs text-muted">
                No evergreen queues yet. Assign posts to a queue in the Composer to auto-recycle them.
              </div>
            ) : (
              evergreens.map((eq) => (
                <div key={eq.id} className="flex flex-wrap items-center justify-between gap-2 rounded-2xl border border-subtle bg-elevated p-4">
                  <div>
                    <p className="text-sm font-bold text-fg">{eq.name}</p>
                    <p className="text-xs text-muted">
                      {(eq.schedule_slots || []).map((s) => formatMinutesAsHHMM(s.time)).join(', ') || 'No slots'} ·{' '}
                      {eq.timezone_name}
                    </p>
                  </div>
                  <div className="flex items-center gap-1.5">
                    <button
                      type="button"
                      onClick={async () => {
                        await api.updateEvergreen(eq.id, { paused: !eq.paused });
                        await load();
                      }}
                      className="btn-secondary px-2.5 py-1 text-xs"
                    >
                      {eq.paused ? <Play className="h-3 w-3" /> : <Pause className="h-3 w-3" />}
                      {eq.paused ? 'Resume' : 'Pause'}
                    </button>
                    <button
                      type="button"
                      onClick={async () => {
                        await api.updateEvergreen(eq.id, { shuffle: !eq.shuffle });
                        await load();
                      }}
                      className={`btn-secondary px-2.5 py-1 text-xs ${eq.shuffle ? 'border-brand text-brand-softText' : ''}`}
                    >
                      <Shuffle className="h-3 w-3" />
                    </button>
                    <button
                      type="button"
                      onClick={async () => {
                        await api.deleteEvergreen(eq.id);
                        await load();
                      }}
                      className="btn-danger px-2 py-1 text-xs"
                    >
                      <Trash2 className="h-3.5 w-3.5" />
                    </button>
                  </div>
                </div>
              ))
            )}
          </div>
        </div>
      ) : tab === 'dm' ? (
        <div className="grid grid-cols-1 gap-5 lg:grid-cols-12">
          <form onSubmit={handleCreateDmRule} className="space-y-3 rounded-2xl border border-subtle bg-elevated p-4 lg:col-span-5">
            <h3 className="text-sm font-bold text-fg">New Comment-to-DM Rule</h3>
            <input className="input text-xs" placeholder="Rule Name (e.g. Free Guide DM)" value={dmName} onChange={(e) => setDmName(e.target.value)} required />
            <select className="input text-xs" value={dmPlatform} onChange={(e) => setDmPlatform(e.target.value)}>
              <option value="instagram">Instagram</option>
              <option value="facebook">Facebook</option>
            </select>
            <input className="input text-xs" placeholder="Trigger keywords (comma-separated)" value={dmKeywords} onChange={(e) => setDmKeywords(e.target.value)} />
            <input className="input text-xs" placeholder="Exclude keywords" value={dmExclude} onChange={(e) => setDmExclude(e.target.value)} />
            <input className="input text-xs" placeholder="Public comment reply template" value={dmReply} onChange={(e) => setDmReply(e.target.value)} />
            <textarea rows={2} className="input text-xs" placeholder="Private DM template" value={dmMessage} onChange={(e) => setDmMessage(e.target.value)} />
            <div className="flex flex-wrap gap-1.5">
              {integrations
                .filter((i) => i.provider_id.includes('instagram') || i.provider_id === 'facebook')
                .map((ch) => {
                  const picked = dmChannels.includes(ch.id);
                  return (
                    <button
                      key={ch.id}
                      type="button"
                      onClick={() => setDmChannels((p) => (picked ? p.filter((x) => x !== ch.id) : [...p, ch.id]))}
                      className={`rounded-lg border px-2 py-1 text-[11px] ${
                        picked ? 'border-brand bg-brand-soft text-brand-softText' : 'border-subtle bg-panel text-muted'
                      }`}
                    >
                      {ch.custom_name || ch.name}
                    </button>
                  );
                })}
            </div>
            <button type="submit" className="btn-primary w-full text-xs">
              <Plus className="h-3.5 w-3.5" /> Save Automation
            </button>
          </form>

          <div className="space-y-3 lg:col-span-7">
            {automations.length === 0 ? (
              <div className="rounded-2xl border border-dashed border-subtle p-10 text-center text-xs text-muted">
                No Comment-to-DM rules yet.
              </div>
            ) : (
              automations.map((r) => (
                <div key={r.id} className="rounded-2xl border border-subtle bg-elevated p-4">
                  <div className="flex items-center justify-between gap-2">
                    <div className="flex items-center gap-2">
                      <PlatformBadge providerId={r.platform} size="sm" />
                      <div>
                        <p className="text-sm font-bold text-fg">{r.name}</p>
                        <p className="text-xs text-muted">
                          Keywords: {(r.trigger?.keywords || []).join(', ') || 'Any'}
                        </p>
                      </div>
                    </div>
                    <div className="flex items-center gap-1.5">
                      <button type="button" onClick={() => void openRuns(r.id)} className="btn-secondary px-2.5 py-1 text-xs">
                        Run History
                      </button>
                      <button
                        type="button"
                        onClick={async () => {
                          await api.deleteAutomation(r.id);
                          await load();
                        }}
                        className="btn-danger px-2 py-1 text-xs"
                      >
                        <Trash2 className="h-3.5 w-3.5" />
                      </button>
                    </div>
                  </div>
                </div>
              ))
            )}
            {runsModalRuleId && (
              <div className="rounded-2xl border border-brand/30 bg-panel p-4 text-xs">
                <div className="mb-2 flex items-center justify-between">
                  <span className="font-bold text-fg">Automation Run History</span>
                  <button type="button" onClick={() => setRunsModalRuleId(null)} className="text-muted hover:text-fg">Close</button>
                </div>
                {runsList.length === 0 ? (
                  <p className="text-muted">No executions recorded yet for this rule.</p>
                ) : (
                  <div className="space-y-1.5">
                    {runsList.map((run) => (
                      <div key={run.id} className="flex items-center justify-between rounded-lg bg-elevated px-2.5 py-1.5">
                        <span>{run.sender_id} · <strong>{run.status}</strong></span>
                        <span className="text-muted">{formatShortDateTime(run.created_at)}</span>
                      </div>
                    ))}
                  </div>
                )}
              </div>
            )}
          </div>
        </div>
      ) : (
        /* ENGAGEMENT PLUGS */
        <div className="grid grid-cols-1 gap-5 lg:grid-cols-12">
          <form onSubmit={handleCreatePlug} className="space-y-3 rounded-2xl border border-subtle bg-elevated p-4 lg:col-span-5">
            <h3 className="text-sm font-bold text-fg">Configure Engagement Plug</h3>
            <select className="input text-xs" value={plugChannelId} onChange={(e) => setPlugChannelId(e.target.value)} required>
              <option value="">Select Channel...</option>
              {integrations.map((ch) => (
                <option key={ch.id} value={ch.id}>
                  {ch.custom_name || ch.name} ({ch.provider_id})
                </option>
              ))}
            </select>
            <select className="input text-xs" value={plugType} onChange={(e) => setPlugType(e.target.value)}>
              <option value="auto_plug">Auto-Plug Reply (on likes threshold)</option>
              <option value="auto_repost">Auto-Repost (boost winning posts)</option>
            </select>
            <div>
              <label className="mb-1 block text-[11px] text-muted">Minimum Likes Threshold</label>
              <input type="number" min={1} className="input text-xs" value={plugThreshold} onChange={(e) => setPlugThreshold(Number(e.target.value) || 25)} />
            </div>
            {plugType === 'auto_plug' && (
              <textarea rows={2} className="input text-xs" placeholder="Plug reply message..." value={plugMessage} onChange={(e) => setPlugMessage(e.target.value)} />
            )}
            <button type="submit" className="btn-primary w-full text-xs">
              <Zap className="h-3.5 w-3.5" /> Save Plug
            </button>
          </form>

          <div className="space-y-3 lg:col-span-7">
            {plugs.length === 0 ? (
              <div className="rounded-2xl border border-dashed border-subtle p-10 text-center text-xs text-muted">
                No engagement plugs configured yet.
              </div>
            ) : (
              plugs.map((pl) => {
                const ch = integrations.find((i) => i.id === pl.integration_id);
                return (
                  <div key={pl.id} className="flex items-center justify-between gap-2 rounded-2xl border border-subtle bg-elevated p-4">
                    <div className="flex items-center gap-2.5">
                      <PlatformBadge providerId={ch?.provider_id || 'x'} size="sm" />
                      <div>
                        <p className="text-sm font-bold text-fg">{pl.plug_type} — {ch?.custom_name || ch?.name || pl.integration_id}</p>
                        <p className="text-xs text-muted">{JSON.stringify(pl.config)}</p>
                      </div>
                    </div>
                    <button
                      type="button"
                      onClick={async () => {
                        await api.deletePlug(pl.id);
                        await load();
                      }}
                      className="btn-danger px-2 py-1 text-xs"
                    >
                      <Trash2 className="h-3.5 w-3.5" />
                    </button>
                  </div>
                );
              })
            )}
          </div>
        </div>
      )}
    </div>
  );
}
