import React, { useEffect, useMemo, useState } from 'react';
import {
  AlertTriangle,
  Bookmark,
  CalendarClock,
  CheckCircle2,
  Clock,
  FileSignature,
  ImagePlus,
  Link2,
  Loader2,
  MessageSquarePlus,
  Repeat,
  Send,
  ShieldCheck,
  Sparkles,
  Tag as TagIcon,
  Trash2,
  X,
} from 'lucide-react';
import { useAuth } from '../context/AuthContext';
import { useToast } from '../context/ToastContext';
import { api } from '../lib/api';
import {
  COMMON_TIMEZONES,
  countTextUnits,
  detectBrowserTimezone,
  getCharLimit,
  getMediaUrl,
  toLocalDatetimeInput,
} from '../lib/platforms';
import type {
  ContentSet,
  CreatePostPayload,
  EvergreenQueue,
  Integration,
  MediaAsset,
  PostItem,
  ProviderCapabilities,
  Signature,
  Tag,
  ValidationResponse,
} from '../types/api';
import { MediaPickerModal } from './MediaPickerModal';
import { PlatformBadge } from './PlatformBadge';
import { PlatformPreview } from './PlatformPreview';

interface ChannelDraft {
  content: string;
  title: string;
  media: MediaAsset[];
  comments: Array<{ content: string; delay_minutes: number }>;
  customized: boolean;
}

const TITLE_PROVIDERS = new Set(['youtube', 'reddit', 'devto', 'hashnode', 'medium', 'wordpress', 'pinterest', 'tumblr', 'dribbble', 'lemmy']);

export function ComposerModal({
  open,
  integrations,
  providers,
  initialPost,
  initialDate,
  initialContent,
  onClose,
  onSaved,
}: {
  open: boolean;
  integrations: Integration[];
  providers: ProviderCapabilities[];
  initialPost?: PostItem | null;
  initialDate?: Date | null;
  initialContent?: string;
  onClose: () => void;
  onSaved: () => void;
}) {
  const { user } = useAuth();
  const { toast } = useToast();

  const [selectedIds, setSelectedIds] = useState<string[]>([]);
  const [activeTab, setActiveTab] = useState<string>('global');

  const [globalDraft, setGlobalDraft] = useState<ChannelDraft>({
    content: '',
    title: '',
    media: [],
    comments: [],
    customized: false,
  });
  const [channelDrafts, setChannelDrafts] = useState<Record<string, ChannelDraft>>({});

  // Schedule & metadata
  const [publishLocal, setPublishLocal] = useState('');
  const [timezone, setTimezone] = useState(() => user?.timezone_name || detectBrowserTimezone());
  const [recurrenceType, setRecurrenceType] = useState<'none' | 'DAILY' | 'WEEKLY' | 'MONTHLY' | 'CUSTOM'>('none');
  const [customDays, setCustomDays] = useState(14);
  const [recurrenceEnd, setRecurrenceEnd] = useState('');
  const [recurrenceMax, setRecurrenceMax] = useState('');
  const [evergreenId, setEvergreenId] = useState('');
  const [selectedTagIds, setSelectedTagIds] = useState<string[]>([]);
  const [shortLink, setShortLink] = useState(false);

  // Auxiliary data
  const [tags, setTags] = useState<Tag[]>([]);
  const [signatures, setSignatures] = useState<Signature[]>([]);
  const [sets, setSets] = useState<ContentSet[]>([]);
  const [evergreens, setEvergreens] = useState<EvergreenQueue[]>([]);
  const [newTagName, setNewTagName] = useState('');

  // Popovers & Modals
  const [mediaOpen, setMediaOpen] = useState(false);
  const [sigMenuOpen, setSigMenuOpen] = useState(false);
  const [setMenuOpen, setSetMenuOpen] = useState(false);
  const [aiOpen, setAiOpen] = useState(false);
  const [aiPrompt, setAiPrompt] = useState('');
  const [aiAction, setAiAction] = useState<'generate' | 'rewrite' | 'hashtags' | 'thread' | 'shorten' | 'alt_text'>('generate');
  const [aiTone, setAiTone] = useState('professional');
  const [aiVariants, setAiVariants] = useState<string[]>([]);
  const [aiLoading, setAiLoading] = useState(false);

  // Template variable substitution modal
  const [varPromptSet, setVarPromptSet] = useState<{ text: string; vars: string[]; values: Record<string, string> } | null>(null);

  // Validation & saving
  const [validation, setValidation] = useState<ValidationResponse | null>(null);
  const [validating, setValidating] = useState(false);
  const [submitting, setSubmitting] = useState(false);

  const capsMap = useMemo(() => {
    const m = new Map<string, ProviderCapabilities>();
    for (const p of providers) m.set(p.identifier, p);
    return m;
  }, [providers]);

  const integrationMap = useMemo(() => {
    const m = new Map<string, Integration>();
    for (const i of integrations) m.set(i.id, i);
    return m;
  }, [integrations]);

  useEffect(() => {
    if (!open) return;
    setActiveTab('global');
    setValidation(null);
    setAiVariants([]);
    setAiOpen(false);
    setSigMenuOpen(false);
    setSetMenuOpen(false);
    setTimezone(initialPost?.timezone_name || user?.timezone_name || detectBrowserTimezone());

    if (initialPost) {
      setSelectedIds([initialPost.integration_id]);
      setGlobalDraft({
        content: initialPost.content || '',
        title: initialPost.title || '',
        media: initialPost.media || [],
        comments: [],
        customized: false,
      });
      setChannelDrafts({});
      setPublishLocal(toLocalDatetimeInput(initialPost.publish_at));
      setSelectedTagIds(initialPost.tag_ids || (initialPost.tags || []).map((t) => t.id));
      setEvergreenId(initialPost.evergreen_queue_id || '');
    } else {
      const enabled = integrations.filter((i) => !i.disabled);
      setSelectedIds(enabled.length > 0 ? [enabled[0].id] : []);
      setGlobalDraft({
        content: initialContent || '',
        title: '',
        media: [],
        comments: [],
        customized: false,
      });
      setChannelDrafts({});
      setPublishLocal(toLocalDatetimeInput(initialDate ? initialDate.toISOString() : undefined));
      setSelectedTagIds([]);
      setEvergreenId('');
      setRecurrenceType('none');
      setRecurrenceEnd('');
      setRecurrenceMax('');
    }

    // Load tags, signatures, sets, evergreen queues
    Promise.allSettled([api.listTags(), api.listSignatures(), api.listSets(), api.listEvergreen()]).then(
      ([tRes, sRes, setRes, eRes]) => {
        if (tRes.status === 'fulfilled') setTags(tRes.value.tags || []);
        if (sRes.status === 'fulfilled') {
          const sigs = sRes.value.signatures || [];
          setSignatures(sigs);
          if (!initialPost && !initialContent) {
            const auto = sigs.find((s) => s.auto_add);
            if (auto) {
              setGlobalDraft((prev) =>
                prev.content ? prev : { ...prev, content: `\n\n${auto.content}` }
              );
            }
          }
        }
        if (setRes.status === 'fulfilled') setSets(setRes.value.sets || []);
        if (eRes.status === 'fulfilled') setEvergreens(eRes.value.queues || []);
      }
    );
  }, [open, initialPost, initialDate, initialContent, integrations, user]);

  if (!open) return null;

  const activeDraft: ChannelDraft =
    activeTab === 'global'
      ? globalDraft
      : channelDrafts[activeTab]?.customized
        ? channelDrafts[activeTab]
        : globalDraft;

  const updateActiveDraft = (updater: (prev: ChannelDraft) => ChannelDraft) => {
    if (activeTab === 'global') {
      setGlobalDraft((prev) => updater(prev));
    } else {
      setChannelDrafts((prev) => {
        const base = prev[activeTab]?.customized ? prev[activeTab] : { ...globalDraft, customized: true };
        return { ...prev, [activeTab]: { ...updater(base), customized: true } };
      });
    }
  };

  const toggleChannel = (id: string) => {
    setSelectedIds((prev) => {
      const next = prev.includes(id) ? prev.filter((x) => x !== id) : [...prev, id];
      if (!next.includes(activeTab)) setActiveTab('global');
      return next;
    });
  };

  const previewIntegration =
    activeTab !== 'global'
      ? integrationMap.get(activeTab)
      : selectedIds[0]
        ? integrationMap.get(selectedIds[0])
        : undefined;
  const previewProviderId = previewIntegration?.provider_id || 'x';
  const previewCaps = capsMap.get(previewProviderId);

  const activeHasMedia = activeDraft.media.length > 0;
  const charCount = countTextUnits(activeDraft.content, Boolean(previewCaps?.count_chars_as_graphemes));
  const charLimit = getCharLimit(previewCaps, activeHasMedia);
  const overLimit = charCount > charLimit;

  const showTitleInput =
    activeTab === 'global'
      ? selectedIds.some((id) => TITLE_PROVIDERS.has(integrationMap.get(id)?.provider_id || ''))
      : TITLE_PROVIDERS.has(previewProviderId);

  const buildRecurrenceRule = (): string | null => {
    if (recurrenceType === 'none') return null;
    if (recurrenceType === 'DAILY') return 'RRULE:FREQ=DAILY;INTERVAL=1';
    if (recurrenceType === 'WEEKLY') return 'RRULE:FREQ=WEEKLY;INTERVAL=1';
    if (recurrenceType === 'MONTHLY') return 'RRULE:FREQ=MONTHLY;INTERVAL=1';
    return `RRULE:FREQ=DAILY;INTERVAL=${Math.max(1, customDays)}`;
  };

  const buildPayload = (mode: CreatePostPayload['mode']): CreatePostPayload => {
    const publishIso = publishLocal ? new Date(publishLocal).toISOString() : new Date().toISOString();
    return {
      mode,
      publish_at: publishIso,
      timezone_name: timezone,
      short_link: shortLink,
      recurrence_rule: buildRecurrenceRule(),
      recurrence_end_at: recurrenceEnd ? new Date(recurrenceEnd).toISOString() : null,
      recurrence_max_count: recurrenceMax ? Number(recurrenceMax) : null,
      evergreen_queue_id: evergreenId || null,
      tag_ids: selectedTagIds,
      posts: selectedIds.map((id) => {
        const d = channelDrafts[id]?.customized ? channelDrafts[id] : globalDraft;
        return {
          integration_id: id,
          content: d.content,
          title: d.title.trim() || undefined,
          media_ids: d.media.map((m) => m.id),
          settings: {},
          comments: d.comments
            .filter((c) => c.content.trim().length > 0)
            .map((c) => ({ content: c.content, delay_minutes: c.delay_minutes || 0 })),
        };
      }),
    };
  };

  const handleValidate = async () => {
    if (selectedIds.length === 0) {
      toast('Select at least one channel', 'warning');
      return;
    }
    setValidating(true);
    try {
      const res = await api.validatePosts(buildPayload('schedule'));
      setValidation(res);
      if (res.valid) toast('Pre-flight check passed!', 'success');
    } catch (err) {
      toast(err instanceof Error ? err.message : 'Validation request failed', 'error');
    } finally {
      setValidating(false);
    }
  };

  const handleSubmit = async (mode: CreatePostPayload['mode']) => {
    if (selectedIds.length === 0) {
      toast('Select at least one channel to publish to', 'warning');
      return;
    }
    setSubmitting(true);
    try {
      const payload = buildPayload(mode);
      if (initialPost) {
        const p = payload.posts[0];
        const stateMap: Record<CreatePostPayload['mode'], string> = {
          draft: 'DRAFT',
          approval: 'PENDING_APPROVAL',
          schedule: 'QUEUE',
          now: 'QUEUE',
        };
        await api.updatePost(initialPost.id, {
          content: p.content,
          title: p.title ?? null,
          media_ids: p.media_ids,
          publish_at: payload.publish_at,
          timezone_name: payload.timezone_name,
          state: stateMap[mode],
          tag_ids: payload.tag_ids,
          recurrence_rule: payload.recurrence_rule,
        });
        if (mode === 'now') {
          await api.publishPostNow(initialPost.id);
        }
        toast('Post updated!', 'success');
      } else {
        await api.createPosts(payload);
        const msg =
          mode === 'draft'
            ? 'Saved as draft'
            : mode === 'approval'
              ? 'Submitted for approval'
              : mode === 'now'
                ? 'Published / queued for immediate send!'
                : 'Post scheduled!';
        toast(msg, 'success');
      }
      onSaved();
      onClose();
    } catch (err) {
      toast(err instanceof Error ? err.message : 'Failed to save post', 'error');
    } finally {
      setSubmitting(false);
    }
  };

  const handleFindNextSlot = async () => {
    try {
      const res = await api.findSlot(selectedIds[0]);
      if (res.next_slot_at) {
        setPublishLocal(toLocalDatetimeInput(res.next_slot_at));
        toast('Next available slot selected', 'success');
      }
    } catch (err) {
      toast(err instanceof Error ? err.message : 'Could not find next slot', 'error');
    }
  };

  const insertText = (snippet: string) => {
    updateActiveDraft((prev) => ({
      ...prev,
      content: prev.content ? `${prev.content}\n${snippet}` : snippet,
    }));
  };

  const handlePickSet = (s: ContentSet) => {
    setSetMenuOpen(false);
    const raw =
      typeof s.content === 'string'
        ? s.content
        : typeof s.content?.text === 'string'
          ? s.content.text
          : typeof s.content?.body === 'string'
            ? s.content.body
            : JSON.stringify(s.content);
    const matches = Array.from(raw.matchAll(/\{\{([a-zA-Z0-9_.-]+)\}\}/g)).map((m) => m[1]);
    const uniqueVars = Array.from(new Set(matches));
    if (uniqueVars.length > 0) {
      const values: Record<string, string> = {};
      for (const v of uniqueVars) values[v] = '';
      setVarPromptSet({ text: raw, vars: uniqueVars, values });
    } else {
      insertText(raw);
    }
  };

  const applyVarTemplate = () => {
    if (!varPromptSet) return;
    let output = varPromptSet.text;
    for (const v of varPromptSet.vars) {
      output = output.split(`{{${v}}}`).join(varPromptSet.values[v] || `{{${v}}}`);
    }
    insertText(output);
    setVarPromptSet(null);
  };

  const handleAiGenerate = async () => {
    const prompt = aiPrompt.trim() || activeDraft.content.trim();
    if (!prompt) {
      toast('Enter a topic or write some draft text first', 'warning');
      return;
    }
    setAiLoading(true);
    try {
      const res = await api.aiGenerate({
        prompt,
        platform: previewProviderId,
        tone: aiTone,
        action: aiAction,
        count: 3,
      });
      setAiVariants(res.variants || []);
    } catch (err) {
      toast(err instanceof Error ? err.message : 'AI generation failed', 'error');
    } finally {
      setAiLoading(false);
    }
  };

  const handleCreateQuickTag = async () => {
    if (!newTagName.trim()) return;
    try {
      const res = await api.createTag({ name: newTagName.trim(), color: '#612bd3' });
      setTags((prev) => [...prev, res.tag]);
      setSelectedTagIds((prev) => [...prev, res.tag.id]);
      setNewTagName('');
    } catch (err) {
      toast(err instanceof Error ? err.message : 'Could not create tag', 'error');
    }
  };

  const tzOptions = Array.from(new Set([timezone, ...COMMON_TIMEZONES]));

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/70 p-2 backdrop-blur-sm sm:p-4">
      <div className="flex h-[94vh] w-full max-w-6xl flex-col overflow-hidden rounded-modal border border-subtle bg-panel shadow-2xl">
        {/* Header */}
        <div className="flex items-center justify-between border-b border-hairline px-5 py-3.5">
          <div>
            <h2 className="text-base font-bold text-fg">{initialPost ? 'Edit Post' : 'Create Post'}</h2>
            <p className="text-xs text-muted">Compose once globally or customize per platform with live pre-flight checks.</p>
          </div>
          <div className="flex items-center gap-2">
            <button
              type="button"
              disabled={validating}
              onClick={() => void handleValidate()}
              className="btn-secondary py-1.5 text-xs"
            >
              {validating ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <ShieldCheck className="h-3.5 w-3.5 text-emerald-400" />}
              Pre-Flight Check
            </button>
            <button type="button" onClick={onClose} className="rounded-lg p-1.5 text-muted hover:bg-hover hover:text-fg">
              <X className="h-5 w-5" />
            </button>
          </div>
        </div>

        {/* Channel Picker Bar */}
        <div className="flex flex-wrap items-center gap-2 border-b border-hairline bg-elevated/40 px-5 py-2.5">
          <span className="text-xs font-semibold text-muted">Channels:</span>
          {integrations.map((ch) => {
            const picked = selectedIds.includes(ch.id);
            return (
              <button
                key={ch.id}
                type="button"
                disabled={Boolean(initialPost && ch.id !== initialPost.integration_id)}
                onClick={() => toggleChannel(ch.id)}
                className={`inline-flex items-center gap-1.5 rounded-full border px-2.5 py-1 text-xs font-medium transition ${
                  picked
                    ? 'border-brand bg-brand-soft text-brand-softText'
                    : 'border-subtle bg-panel text-muted hover:text-fg'
                }`}
              >
                <PlatformBadge providerId={ch.provider_id} size="xs" />
                <span className="max-w-[120px] truncate">{ch.custom_name || ch.name}</span>
              </button>
            );
          })}
          {integrations.length === 0 && (
            <span className="text-xs text-amber-400">No channels connected yet — add a channel from the Calendar sidebar first.</span>
          )}
        </div>

        {/* Split-Pane Main Area */}
        <div className="grid min-h-0 flex-1 grid-cols-1 divide-y divide-hairline overflow-y-auto lg:grid-cols-12 lg:divide-x lg:divide-y-0 lg:overflow-hidden">
          {/* LEFT PANE: Editor + Controls (7 cols) */}
          <div className="flex min-h-0 flex-col lg:col-span-7 lg:overflow-y-auto">
            {/* Global vs Per-Channel Tabs */}
            {selectedIds.length > 0 && (
              <div className="flex items-center gap-1 overflow-x-auto border-b border-hairline px-5 pt-2.5">
                <button
                  type="button"
                  onClick={() => setActiveTab('global')}
                  className={`border-b-2 px-3 py-2 text-xs font-semibold transition ${
                    activeTab === 'global'
                      ? 'border-brand text-brand-softText'
                      : 'border-transparent text-muted hover:text-fg'
                  }`}
                >
                  Global Content
                </button>
                {selectedIds.map((id) => {
                  const ch = integrationMap.get(id);
                  if (!ch) return null;
                  const isCustom = Boolean(channelDrafts[id]?.customized);
                  return (
                    <button
                      key={id}
                      type="button"
                      onClick={() => setActiveTab(id)}
                      className={`inline-flex shrink-0 items-center gap-1.5 border-b-2 px-3 py-2 text-xs font-semibold transition ${
                        activeTab === id
                          ? 'border-brand text-brand-softText'
                          : 'border-transparent text-muted hover:text-fg'
                      }`}
                    >
                      <PlatformBadge providerId={ch.provider_id} size="xs" />
                      <span>{ch.custom_name || ch.name}</span>
                      {isCustom && <span className="h-1.5 w-1.5 rounded-full bg-ai" title="Customized" />}
                    </button>
                  );
                })}
              </div>
            )}

            <div className="space-y-4 p-5">
              {/* Validation Banner */}
              {validation && !validation.valid && (
                <div className="rounded-xl border border-red-500/40 bg-red-500/10 p-3 text-xs text-red-300">
                  <p className="mb-1 flex items-center gap-1.5 font-bold">
                    <AlertTriangle className="h-4 w-4" /> Pre-Flight Validation Issues
                  </p>
                  <ul className="list-disc space-y-0.5 pl-5">
                    {validation.errors.flatMap((err) =>
                      err.issues.map((iss, idx) => (
                        <li key={`${err.integration_id}-${idx}`}>
                          <strong>{integrationMap.get(err.integration_id)?.name || err.integration_id}</strong> ({iss.field}):{' '}
                          {iss.message}
                        </li>
                      ))
                    )}
                  </ul>
                </div>
              )}

              {/* Title Input (for YouTube/Reddit/Blogs/Pinterest) */}
              {showTitleInput && (
                <div>
                  <label className="mb-1 block text-xs font-semibold text-muted">Post / Video / Article Title</label>
                  <input
                    className="input"
                    placeholder="Enter an engaging headline..."
                    value={activeDraft.title}
                    onChange={(e) => updateActiveDraft((prev) => ({ ...prev, title: e.target.value }))}
                  />
                </div>
              )}

              {/* Body Textarea + Toolbar */}
              <div className="rounded-xl border border-subtle bg-elevated focus-within:border-brand">
                <textarea
                  rows={6}
                  className="w-full resize-y bg-transparent p-3.5 text-sm text-fg placeholder:text-muted focus:outline-none"
                  placeholder="Write your post copy here..."
                  value={activeDraft.content}
                  onChange={(e) => updateActiveDraft((prev) => ({ ...prev, content: e.target.value }))}
                />

                {/* Attached Media Strip */}
                {activeDraft.media.length > 0 && (
                  <div className="flex flex-wrap gap-2 border-t border-hairline px-3.5 py-2.5">
                    {activeDraft.media.map((m) => (
                      <div key={m.id} className="group relative h-16 w-16 overflow-hidden rounded-lg border border-subtle bg-panel">
                        {m.media_type === 'image' ? (
                          <img src={getMediaUrl(m)} alt={m.alt_text || ''} className="h-full w-full object-cover" />
                        ) : (
                          <div className="flex h-full w-full items-center justify-center text-[10px] text-muted">
                            {m.media_type}
                          </div>
                        )}
                        <button
                          type="button"
                          onClick={() =>
                            updateActiveDraft((prev) => ({
                              ...prev,
                              media: prev.media.filter((x) => x.id !== m.id),
                            }))
                          }
                          className="absolute right-0.5 top-0.5 rounded-full bg-black/70 p-0.5 text-white hover:bg-red-500"
                        >
                          <X className="h-3 w-3" />
                        </button>
                      </div>
                    ))}
                  </div>
                )}

                {/* Rich Action Bar */}
                <div className="flex flex-wrap items-center justify-between gap-2 border-t border-hairline px-3 py-2">
                  <div className="flex flex-wrap items-center gap-1">
                    <button
                      type="button"
                      onClick={() => setMediaOpen(true)}
                      className="btn-ghost px-2 py-1 text-xs"
                    >
                      <ImagePlus className="h-3.5 w-3.5" /> Media
                    </button>

                    {/* Signatures Dropdown */}
                    <div className="relative">
                      <button
                        type="button"
                        onClick={() => {
                          setSigMenuOpen((v) => !v);
                          setSetMenuOpen(false);
                        }}
                        className="btn-ghost px-2 py-1 text-xs"
                      >
                        <FileSignature className="h-3.5 w-3.5" /> Signature
                      </button>
                      {sigMenuOpen && (
                        <div className="absolute left-0 top-full z-30 mt-1 w-56 rounded-xl border border-subtle bg-panel p-1.5 shadow-xl">
                          {signatures.length === 0 ? (
                            <p className="p-2 text-xs text-muted">No signatures yet (add in Settings).</p>
                          ) : (
                            signatures.map((s) => (
                              <button
                                key={s.id}
                                type="button"
                                onClick={() => {
                                  insertText(s.content);
                                  setSigMenuOpen(false);
                                }}
                                className="block w-full rounded-lg px-2.5 py-1.5 text-left text-xs hover:bg-hover"
                              >
                                <p className="font-semibold text-fg">{s.name}</p>
                                <p className="truncate text-[11px] text-muted">{s.content}</p>
                              </button>
                            ))
                          )}
                        </div>
                      )}
                    </div>

                    {/* Templates / Hashtag Sets Dropdown */}
                    <div className="relative">
                      <button
                        type="button"
                        onClick={() => {
                          setSetMenuOpen((v) => !v);
                          setSigMenuOpen(false);
                        }}
                        className="btn-ghost px-2 py-1 text-xs"
                      >
                        <Bookmark className="h-3.5 w-3.5" /> Templates
                      </button>
                      {setMenuOpen && (
                        <div className="absolute left-0 top-full z-30 mt-1 w-60 rounded-xl border border-subtle bg-panel p-1.5 shadow-xl">
                          {sets.length === 0 ? (
                            <p className="p-2 text-xs text-muted">No templates/hashtags yet (add in Settings).</p>
                          ) : (
                            sets.map((s) => (
                              <button
                                key={s.id}
                                type="button"
                                onClick={() => handlePickSet(s)}
                                className="block w-full rounded-lg px-2.5 py-1.5 text-left text-xs hover:bg-hover"
                              >
                                <div className="flex items-center justify-between">
                                  <span className="font-semibold text-fg">{s.name}</span>
                                  <span className="rounded bg-elevated px-1 text-[9px] uppercase text-muted">
                                    {s.category}
                                  </span>
                                </div>
                              </button>
                            ))
                          )}
                        </div>
                      )}
                    </div>

                    <button
                      type="button"
                      onClick={() => setAiOpen((v) => !v)}
                      className="btn-ai px-2.5 py-1 text-xs"
                    >
                      <Sparkles className="h-3.5 w-3.5" /> AI Assist
                    </button>
                  </div>

                  {/* Live Char / Grapheme Counter */}
                  <span
                    className={`text-xs font-semibold ${
                      overLimit ? 'text-red-400' : charCount > charLimit * 0.85 ? 'text-amber-400' : 'text-muted'
                    }`}
                  >
                    {charCount.toLocaleString()} / {charLimit.toLocaleString()}
                    {previewCaps?.count_chars_as_graphemes ? ' gr' : ' ch'}
                    {activeHasMedia && previewCaps && previewCaps.max_chars_with_media !== previewCaps.max_chars_text
                      ? ' (with media)'
                      : ''}
                  </span>
                </div>
              </div>

              {/* AI Assist Popover Panel */}
              {aiOpen && (
                <div className="space-y-2.5 rounded-xl border border-ai/40 bg-ai/5 p-3.5">
                  <div className="flex flex-wrap items-center gap-2">
                    <select
                      className="input w-36 py-1.5 text-xs"
                      value={aiAction}
                      onChange={(e) => setAiAction(e.target.value as typeof aiAction)}
                    >
                      <option value="generate">Generate Post</option>
                      <option value="rewrite">Rewrite / Polish</option>
                      <option value="hashtags">Generate Hashtags</option>
                      <option value="thread">Split into Thread</option>
                      <option value="shorten">Shorten</option>
                    </select>
                    <select
                      className="input w-32 py-1.5 text-xs"
                      value={aiTone}
                      onChange={(e) => setAiTone(e.target.value)}
                    >
                      <option value="professional">Professional</option>
                      <option value="casual">Casual</option>
                      <option value="punchy">Punchy</option>
                      <option value="educational">Educational</option>
                    </select>
                    <input
                      className="input min-w-[160px] flex-1 py-1.5 text-xs"
                      placeholder="Topic or instructions (or uses current draft)..."
                      value={aiPrompt}
                      onChange={(e) => setAiPrompt(e.target.value)}
                    />
                    <button
                      type="button"
                      disabled={aiLoading}
                      onClick={() => void handleAiGenerate()}
                      className="btn-ai py-1.5 text-xs"
                    >
                      {aiLoading ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Sparkles className="h-3.5 w-3.5" />}
                      Run
                    </button>
                  </div>
                  {aiVariants.length > 0 && (
                    <div className="space-y-1.5">
                      {aiVariants.map((v, i) => (
                        <div key={i} className="flex items-start justify-between gap-2 rounded-lg border border-subtle bg-panel p-2.5 text-xs">
                          <p className="whitespace-pre-wrap text-fg">{v}</p>
                          <button
                            type="button"
                            onClick={() => {
                              if (aiAction === 'hashtags') insertText(v);
                              else updateActiveDraft((prev) => ({ ...prev, content: v }));
                              toast('Inserted AI suggestion', 'success');
                            }}
                            className="btn-secondary shrink-0 px-2 py-1 text-[11px]"
                          >
                            Use
                          </button>
                        </div>
                      ))}
                    </div>
                  )}
                </div>
              )}

              {/* Thread / First Comment Builder */}
              <div className="space-y-2">
                <div className="flex items-center justify-between">
                  <span className="text-xs font-semibold text-muted">
                    First Comment / Thread Replies ({activeDraft.comments.length})
                  </span>
                  <button
                    type="button"
                    onClick={() =>
                      updateActiveDraft((prev) => ({
                        ...prev,
                        comments: [...prev.comments, { content: '', delay_minutes: 0 }],
                      }))
                    }
                    className="btn-ghost px-2 py-1 text-xs text-brand-softText"
                  >
                    <MessageSquarePlus className="h-3.5 w-3.5" /> Add Comment / Thread Item
                  </button>
                </div>
                {activeDraft.comments.map((c, idx) => (
                  <div key={idx} className="rounded-xl border border-subtle bg-elevated p-3">
                    <div className="mb-1.5 flex items-center justify-between gap-2">
                      <span className="text-[11px] font-semibold text-fg">Follow-up #{idx + 1}</span>
                      <div className="flex items-center gap-2">
                        <label className="flex items-center gap-1 text-[11px] text-muted">
                          Delay (min):
                          <input
                            type="number"
                            min={0}
                            max={1440}
                            className="input w-16 py-0.5 text-xs"
                            value={c.delay_minutes}
                            onChange={(e) => {
                              const val = Number(e.target.value) || 0;
                              updateActiveDraft((prev) => ({
                                ...prev,
                                comments: prev.comments.map((item, i) =>
                                  i === idx ? { ...item, delay_minutes: val } : item
                                ),
                              }));
                            }}
                          />
                        </label>
                        <button
                          type="button"
                          onClick={() =>
                            updateActiveDraft((prev) => ({
                              ...prev,
                              comments: prev.comments.filter((_, i) => i !== idx),
                            }))
                          }
                          className="text-muted hover:text-red-400"
                        >
                          <Trash2 className="h-3.5 w-3.5" />
                        </button>
                      </div>
                    </div>
                    <textarea
                      rows={2}
                      className="input text-xs"
                      placeholder="Add link, CTA, or next tweet in thread..."
                      value={c.content}
                      onChange={(e) => {
                        const val = e.target.value;
                        updateActiveDraft((prev) => ({
                          ...prev,
                          comments: prev.comments.map((item, i) => (i === idx ? { ...item, content: val } : item)),
                        }));
                      }}
                    />
                  </div>
                ))}
              </div>

              {/* Scheduling, Recurrence, Evergreen & Tags */}
              <div className="grid grid-cols-1 gap-3 rounded-xl border border-subtle bg-elevated/60 p-4 sm:grid-cols-2">
                <div>
                  <label className="mb-1 flex items-center gap-1 text-xs font-semibold text-muted">
                    <CalendarClock className="h-3.5 w-3.5" /> Publish Date & Time
                  </label>
                  <div className="flex gap-1.5">
                    <input
                      type="datetime-local"
                      className="input flex-1 text-xs"
                      value={publishLocal}
                      onChange={(e) => setPublishLocal(e.target.value)}
                    />
                    <button
                      type="button"
                      onClick={() => void handleFindNextSlot()}
                      className="btn-secondary shrink-0 px-2.5 text-xs"
                      title="Find Next Posting Slot"
                    >
                      <Clock className="h-3.5 w-3.5" /> Slot
                    </button>
                  </div>
                </div>

                <div>
                  <label className="mb-1 block text-xs font-semibold text-muted">IANA Timezone</label>
                  <select className="input text-xs" value={timezone} onChange={(e) => setTimezone(e.target.value)}>
                    {tzOptions.map((tz) => (
                      <option key={tz} value={tz}>
                        {tz}
                      </option>
                    ))}
                  </select>
                </div>

                <div>
                  <label className="mb-1 flex items-center gap-1 text-xs font-semibold text-muted">
                    <Repeat className="h-3.5 w-3.5" /> Recurrence
                  </label>
                  <div className="flex gap-1.5">
                    <select
                      className="input flex-1 text-xs"
                      value={recurrenceType}
                      onChange={(e) => setRecurrenceType(e.target.value as typeof recurrenceType)}
                    >
                      <option value="none">Does not repeat</option>
                      <option value="DAILY">Daily</option>
                      <option value="WEEKLY">Weekly</option>
                      <option value="MONTHLY">Monthly</option>
                      <option value="CUSTOM">Every N days</option>
                    </select>
                    {recurrenceType === 'CUSTOM' && (
                      <input
                        type="number"
                        min={1}
                        className="input w-20 text-xs"
                        value={customDays}
                        onChange={(e) => setCustomDays(Number(e.target.value) || 7)}
                      />
                    )}
                  </div>
                  {recurrenceType !== 'none' && (
                    <div className="mt-1.5 flex gap-1.5">
                      <input
                        type="date"
                        className="input flex-1 py-1 text-[11px]"
                        placeholder="End date"
                        value={recurrenceEnd}
                        onChange={(e) => setRecurrenceEnd(e.target.value)}
                      />
                      <input
                        type="number"
                        min={1}
                        className="input w-24 py-1 text-[11px]"
                        placeholder="Max runs"
                        value={recurrenceMax}
                        onChange={(e) => setRecurrenceMax(e.target.value)}
                      />
                    </div>
                  )}
                </div>

                <div>
                  <label className="mb-1 block text-xs font-semibold text-muted">Evergreen Queue</label>
                  <select className="input text-xs" value={evergreenId} onChange={(e) => setEvergreenId(e.target.value)}>
                    <option value="">None</option>
                    {evergreens.map((eq) => (
                      <option key={eq.id} value={eq.id}>
                        {eq.name}
                      </option>
                    ))}
                  </select>
                </div>

                {/* Tags */}
                <div className="sm:col-span-2">
                  <label className="mb-1.5 flex items-center gap-1 text-xs font-semibold text-muted">
                    <TagIcon className="h-3.5 w-3.5" /> Tags
                  </label>
                  <div className="flex flex-wrap items-center gap-1.5">
                    {tags.map((t) => {
                      const active = selectedTagIds.includes(t.id);
                      return (
                        <button
                          key={t.id}
                          type="button"
                          onClick={() =>
                            setSelectedTagIds((prev) =>
                              prev.includes(t.id) ? prev.filter((x) => x !== t.id) : [...prev, t.id]
                            )
                          }
                          className={`rounded-full border px-2.5 py-0.5 text-[11px] font-semibold transition ${
                            active
                              ? 'border-brand bg-brand-soft text-brand-softText'
                              : 'border-subtle bg-panel text-muted hover:text-fg'
                          }`}
                        >
                          #{t.name}
                        </button>
                      );
                    })}
                    <div className="inline-flex items-center gap-1">
                      <input
                        className="input w-28 py-0.5 text-[11px]"
                        placeholder="+ New tag"
                        value={newTagName}
                        onChange={(e) => setNewTagName(e.target.value)}
                        onKeyDown={(e) => {
                          if (e.key === 'Enter') {
                            e.preventDefault();
                            void handleCreateQuickTag();
                          }
                        }}
                      />
                    </div>
                  </div>
                </div>

                <label className="flex cursor-pointer items-center gap-2 text-xs text-fg sm:col-span-2">
                  <input
                    type="checkbox"
                    checked={shortLink}
                    onChange={(e) => setShortLink(e.target.checked)}
                    className="h-4 w-4 accent-brand"
                  />
                  <Link2 className="h-3.5 w-3.5 text-muted" />
                  <span>Auto-shorten URLs using built-in <code>/s/:code</code> tracker</span>
                </label>
              </div>
            </div>
          </div>

          {/* RIGHT PANE: Live Platform Preview (5 cols) */}
          <div className="flex min-h-0 flex-col bg-canvas/40 p-5 lg:col-span-5 lg:overflow-y-auto">
            <div className="mb-3 flex items-center justify-between">
              <span className="text-xs font-bold uppercase tracking-wider text-muted">Live Platform Preview</span>
              {previewIntegration && <PlatformBadge providerId={previewIntegration.provider_id} size="xs" showLabel />}
            </div>
            <PlatformPreview
              providerId={previewProviderId}
              integration={previewIntegration}
              content={activeDraft.content}
              title={activeDraft.title}
              media={activeDraft.media}
              comments={activeDraft.comments}
            />
            {previewCaps && (
              <div className="mt-4 rounded-xl border border-subtle bg-panel p-3 text-[11px] text-muted">
                <p className="font-semibold text-fg">{previewCaps.display_name} Rules</p>
                <p className="mt-1">
                  Max images: {previewCaps.max_images} · Max videos: {previewCaps.max_videos} · Threads:{' '}
                  {previewCaps.supports_threads_or_comments ? 'Yes' : 'No'}
                </p>
                {previewCaps.caveats?.[0] && <p className="mt-1 text-amber-400/90">{previewCaps.caveats[0]}</p>}
              </div>
            )}
          </div>
        </div>

        {/* Footer Actions */}
        <div className="flex flex-wrap items-center justify-between gap-2 border-t border-hairline bg-panel px-5 py-3.5">
          <button type="button" onClick={onClose} className="btn-ghost text-xs">
            Cancel
          </button>
          <div className="flex flex-wrap items-center gap-2">
            <button
              type="button"
              disabled={submitting}
              onClick={() => void handleSubmit('draft')}
              className="btn-secondary text-xs"
            >
              Save Draft
            </button>
            <button
              type="button"
              disabled={submitting}
              onClick={() => void handleSubmit('approval')}
              className="btn-secondary border-amber-500/40 text-xs text-amber-400 hover:bg-amber-500/10"
            >
              <CheckCircle2 className="h-3.5 w-3.5" /> Submit for Approval
            </button>
            <button
              type="button"
              disabled={submitting}
              onClick={() => void handleSubmit('schedule')}
              className="btn-primary text-xs"
            >
              {submitting ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <CalendarClock className="h-3.5 w-3.5" />}
              Schedule
            </button>
            <button
              type="button"
              disabled={submitting}
              onClick={() => void handleSubmit('now')}
              className="btn-ai text-xs"
            >
              <Send className="h-3.5 w-3.5" /> Post Now
            </button>
          </div>
        </div>
      </div>

      {/* Media Picker Modal */}
      <MediaPickerModal
        open={mediaOpen}
        selectedIds={activeDraft.media.map((m) => m.id)}
        onClose={() => setMediaOpen(false)}
        onConfirm={(assets) => updateActiveDraft((prev) => ({ ...prev, media: assets }))}
      />

      {/* Template Variable Substitution Modal */}
      {varPromptSet && (
        <div className="fixed inset-0 z-[70] flex items-center justify-center bg-black/70 p-4">
          <div className="w-full max-w-md rounded-modal border border-subtle bg-panel p-5 shadow-2xl">
            <h3 className="text-sm font-bold text-fg">Fill Template Variables</h3>
            <div className="mt-3 space-y-2.5">
              {varPromptSet.vars.map((v) => (
                <div key={v}>
                  <label className="mb-1 block text-xs font-semibold text-muted">{`{{${v}}}`}</label>
                  <input
                    className="input text-xs"
                    value={varPromptSet.values[v] || ''}
                    onChange={(e) =>
                      setVarPromptSet((prev) =>
                        prev ? { ...prev, values: { ...prev.values, [v]: e.target.value } } : null
                      )
                    }
                  />
                </div>
              ))}
            </div>
            <div className="mt-4 flex justify-end gap-2">
              <button type="button" onClick={() => setVarPromptSet(null)} className="btn-ghost text-xs">
                Cancel
              </button>
              <button type="button" onClick={applyVarTemplate} className="btn-primary text-xs">
                Insert Template
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
