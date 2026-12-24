import React, { useEffect, useState } from 'react';
import {
  Activity,
  Bookmark,
  Code2,
  Copy,
  ExternalLink,
  FileSignature,
  KeyRound,
  Link2,
  Plus,
  RefreshCw,
  Save,
  ShieldCheck,
  Trash2,
  User as UserIcon,
  UserPlus,
  Users,
  Webhook,
} from 'lucide-react';
import { useAuth } from '../context/AuthContext';
import { useToast } from '../context/ToastContext';
import { api } from '../lib/api';
import { COMMON_TIMEZONES, formatShortDateTime } from '../lib/platforms';
import type { ContentSet, Customer, Role, ShortLink, Signature, TeamInvitation, TeamMember } from '../types/api';
import { AdminOpsPanel, FacebookPermanentPanel, ProviderSetupPanel, WebhooksPanel } from './settings/SettingsPanels';

type SettingsSection =
  | 'profile'
  | 'providers'
  | 'team'
  | 'signatures'
  | 'templates'
  | 'webhooks'
  | 'shortlinks'
  | 'api'
  | 'admin';

const ROLES: Role[] = ['OWNER', 'ADMIN', 'EDITOR', 'APPROVER', 'CONTRIBUTOR', 'VIEWER'];

export function SettingsPage() {
  const { user, org, authStatus, refreshMe } = useAuth();
  const { toast } = useToast();
  const [section, setSection] = useState<SettingsSection>('profile');

  // Profile & Workspace
  const [name, setName] = useState(user?.name || '');
  const [tz, setTz] = useState(user?.timezone_name || 'UTC');
  const [curPw, setCurPw] = useState('');
  const [newPw, setNewPw] = useState('');
  const [emailPrefs, setEmailPrefs] = useState({ success: true, failure: true, streak: true, info: true });
  const [orgName, setOrgName] = useState(org?.name || '');
  const [shortlinkMode, setShortlinkMode] = useState<'ASK' | 'YES' | 'NO'>(org?.shortlink_mode || 'ASK');
  const [utmSource, setUtmSource] = useState('');
  const [utmMedium, setUtmMedium] = useState('social');
  const [utmCampaign, setUtmCampaign] = useState('');

  // Team
  const [members, setMembers] = useState<TeamMember[]>([]);
  const [invitations, setInvitations] = useState<TeamInvitation[]>([]);
  const [customers, setCustomers] = useState<Customer[]>([]);
  const [inviteEmail, setInviteEmail] = useState('');
  const [inviteRole, setInviteRole] = useState<Role>('EDITOR');
  const [inviteCustomerIds, setInviteCustomerIds] = useState<string[]>([]);
  const [lastInviteToken, setLastInviteToken] = useState<string | null>(null);

  // Signatures
  const [signatures, setSignatures] = useState<Signature[]>([]);
  const [sigName, setSigName] = useState('');
  const [sigContent, setSigContent] = useState('');
  const [sigAuto, setSigAuto] = useState(false);

  // Templates & Sets
  const [sets, setSets] = useState<ContentSet[]>([]);
  const [templateName, setTemplateName] = useState('');
  const [setCategory, setSetCategory] = useState<ContentSet['category']>('template');
  const [setBody, setSetBody] = useState('');

  // Short Links
  const [shortLinks, setShortLinks] = useState<ShortLink[]>([]);
  const [slTarget, setSlTarget] = useState('');
  const [slCode, setSlCode] = useState('');

  // Public API Key
  const [newApiKey, setNewApiKey] = useState<string | null>(null);
  const [rotatingKey, setRotatingKey] = useState(false);
  const [confirmRotateKey, setConfirmRotateKey] = useState(false);
  const [apiKeyError, setApiKeyError] = useState<string | null>(null);

  const handleRotateApiKey = async () => {
    setRotatingKey(true);
    setApiKeyError(null);
    try {
      const res = await api.rotateApiKey();
      if (!res?.api_key) {
        throw new Error('Server did not return a new API key');
      }
      setNewApiKey(res.api_key);
      setConfirmRotateKey(false);
      void refreshMe();
      toast('API key generated — copy it now, it is shown only once!', 'success');
    } catch (err) {
      const msg = err instanceof Error ? err.message : 'Key rotation failed';
      setApiKeyError(msg);
      toast(msg, 'error');
    } finally {
      setRotatingKey(false);
    }
  };

  const copyApiKey = async (value: string) => {
    try {
      if (navigator.clipboard?.writeText) {
        await navigator.clipboard.writeText(value);
      } else {
        const ta = document.createElement('textarea');
        ta.value = value;
        ta.style.position = 'fixed';
        ta.style.opacity = '0';
        document.body.appendChild(ta);
        ta.select();
        document.execCommand('copy');
        document.body.removeChild(ta);
      }
      toast('API key copied to clipboard!', 'success');
    } catch {
      toast('Could not copy automatically — select the key text and press Ctrl+C', 'warning');
    }
  };

  useEffect(() => {
    setName(user?.name || '');
    setTz(user?.timezone_name || 'UTC');
    setOrgName(org?.name || '');
    setShortlinkMode(org?.shortlink_mode || 'ASK');
    if (user?.email_prefs) {
      try {
        const parsed = typeof user.email_prefs === 'string' ? JSON.parse(user.email_prefs) : user.email_prefs;
        setEmailPrefs({
          success: parsed.success ?? true,
          failure: parsed.failure ?? true,
          streak: parsed.streak ?? true,
          info: parsed.info ?? true,
        });
      } catch {
        // ignore
      }
    }
    if (org?.default_utm || org?.default_utm_json) {
      try {
        const u = org.default_utm || JSON.parse(org.default_utm_json || '{}');
        setUtmSource(u.utm_source || '');
        setUtmMedium(u.utm_medium || 'social');
        setUtmCampaign(u.utm_campaign || '');
      } catch {
        // ignore
      }
    }
  }, [user, org]);

  useEffect(() => {
    if (section === 'team') {
      Promise.allSettled([api.getTeam(), api.listCustomers()]).then(([tRes, cRes]) => {
        if (tRes.status === 'fulfilled') {
          setMembers(tRes.value.members || []);
          setInvitations(tRes.value.invitations || []);
        }
        if (cRes.status === 'fulfilled') setCustomers(cRes.value.customers || []);
      });
    } else if (section === 'signatures') {
      api.listSignatures().then((r) => setSignatures(r.signatures || [])).catch(() => {});
    } else if (section === 'templates') {
      api.listSets().then((r) => setSets(r.sets || [])).catch(() => {});
    } else if (section === 'shortlinks') {
      api.listShortLinks().then((r) => setShortLinks(r.links || [])).catch(() => {});
    }
  }, [section, org?.id]);

  const navItems: Array<{ id: SettingsSection; label: string; icon: React.ComponentType<{ className?: string }> }> = [
    { id: 'profile', label: 'Profile & Workspace', icon: UserIcon },
    { id: 'providers', label: 'Provider Setup Wizard', icon: KeyRound },
    { id: 'team', label: 'Team & RBAC', icon: Users },
    { id: 'signatures', label: 'Signatures', icon: FileSignature },
    { id: 'templates', label: 'Templates & Hashtags', icon: Bookmark },
    { id: 'webhooks', label: 'Webhooks', icon: Webhook },
    { id: 'shortlinks', label: 'Short Links', icon: Link2 },
    { id: 'api', label: 'Public API & Docs', icon: Code2 },
    { id: 'admin', label: 'Admin Ops & Diagnostics', icon: Activity },
  ];

  const tzOptions = Array.from(new Set([tz, ...COMMON_TIMEZONES]));

  return (
    <div className="flex h-full min-h-0 flex-col lg:flex-row">
      {/* Vertical Settings Sub-Nav (240px desktop) */}
      <aside className="flex w-full shrink-0 flex-col justify-between border-b border-hairline bg-panel p-3 lg:w-[240px] lg:border-b-0 lg:border-r">
        <nav className="flex gap-1 overflow-x-auto lg:flex-col lg:overflow-visible">
          {navItems.map((item) => {
            const Icon = item.icon;
            const active = section === item.id;
            return (
              <button
                key={item.id}
                type="button"
                onClick={() => setSection(item.id)}
                className={`flex shrink-0 items-center gap-2.5 rounded-xl px-3 py-2 text-xs font-semibold transition ${
                  active ? 'bg-brand-soft text-brand-softText' : 'text-muted hover:bg-hover hover:text-fg'
                }`}
              >
                <Icon className="h-4 w-4 shrink-0" />
                <span>{item.label}</span>
              </button>
            );
          })}
        </nav>

        {/* AGPL-3.0 Section 13 Open Source Compliance Footer */}
        <div className="mt-4 hidden rounded-xl border border-subtle bg-elevated p-3 text-[11px] text-muted lg:block">
          <div className="flex items-center gap-1.5 font-bold text-fg">
            <ShieldCheck className="h-3.5 w-3.5 text-emerald-400" /> AGPL-3.0 Open Source
          </div>
          <p className="mt-1 leading-relaxed">
            postiz-my is free software licensed under AGPL-3.0-only.
          </p>
          <a
            href={authStatus?.source_repo || 'https://github.com/postiz-my/postiz-my'}
            target="_blank"
            rel="noreferrer"
            className="mt-1.5 inline-flex items-center gap-1 font-semibold text-brand-softText hover:underline"
          >
            Source Repository <ExternalLink className="h-3 w-3" />
          </a>
        </div>
      </aside>

      {/* Settings Content Area */}
      <div className="min-h-0 flex-1 overflow-y-auto p-4 lg:p-6">
        <div className="mx-auto max-w-4xl">
          {section === 'profile' && (
            <div className="space-y-6">
              {/* Profile Card */}
              <form
                onSubmit={async (e) => {
                  e.preventDefault();
                  try {
                    await api.updateProfile({ name: name.trim(), timezone_name: tz, email_prefs: emailPrefs });
                    await refreshMe();
                    toast('Profile saved', 'success');
                  } catch (err) {
                    toast(err instanceof Error ? err.message : 'Failed to save profile', 'error');
                  }
                }}
                className="space-y-4 rounded-2xl border border-subtle bg-elevated p-5"
              >
                <h3 className="text-sm font-bold text-fg">Personal Profile & Notifications</h3>
                <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                  <div>
                    <label className="mb-1 block text-xs font-semibold text-muted">Display Name</label>
                    <input className="input text-xs" value={name} onChange={(e) => setName(e.target.value)} />
                  </div>
                  <div>
                    <label className="mb-1 block text-xs font-semibold text-muted">IANA Timezone</label>
                    <select className="input text-xs" value={tz} onChange={(e) => setTz(e.target.value)}>
                      {tzOptions.map((t) => (
                        <option key={t} value={t}>{t}</option>
                      ))}
                    </select>
                  </div>
                </div>
                <div className="grid grid-cols-2 gap-2 pt-1 sm:grid-cols-4">
                  {(['success', 'failure', 'streak', 'info'] as const).map((k) => (
                    <label key={k} className="flex cursor-pointer items-center gap-2 rounded-xl border border-subtle bg-panel px-3 py-2 text-xs capitalize text-fg">
                      <input
                        type="checkbox"
                        checked={emailPrefs[k]}
                        onChange={(e) => setEmailPrefs((p) => ({ ...p, [k]: e.target.checked }))}
                        className="h-3.5 w-3.5 accent-brand"
                      />
                      {k} emails
                    </label>
                  ))}
                </div>
                <div className="flex justify-end">
                  <button type="submit" className="btn-primary text-xs">
                    <Save className="h-3.5 w-3.5" /> Save Profile
                  </button>
                </div>
              </form>

              {/* Workspace Card */}
              <form
                onSubmit={async (e) => {
                  e.preventDefault();
                  try {
                    await api.updateOrg({
                      name: orgName.trim(),
                      shortlink_mode: shortlinkMode,
                      default_utm: {
                        utm_source: utmSource.trim(),
                        utm_medium: utmMedium.trim(),
                        utm_campaign: utmCampaign.trim(),
                      },
                    });
                    await refreshMe();
                    toast('Workspace settings updated', 'success');
                  } catch (err) {
                    toast(err instanceof Error ? err.message : 'Workspace update failed', 'error');
                  }
                }}
                className="space-y-4 rounded-2xl border border-subtle bg-elevated p-5"
              >
                <h3 className="text-sm font-bold text-fg">Workspace Settings & Default UTM Presets</h3>
                <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                  <div>
                    <label className="mb-1 block text-xs font-semibold text-muted">Workspace Name</label>
                    <input className="input text-xs" value={orgName} onChange={(e) => setOrgName(e.target.value)} required />
                  </div>
                  <div>
                    <label className="mb-1 block text-xs font-semibold text-muted">Short-Link Preference</label>
                    <select className="input text-xs" value={shortlinkMode} onChange={(e) => setShortlinkMode(e.target.value as typeof shortlinkMode)}>
                      <option value="ASK">Ask per post</option>
                      <option value="YES">Always shorten URLs</option>
                      <option value="NO">Never shorten URLs</option>
                    </select>
                  </div>
                </div>
                <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
                  <input className="input text-xs" placeholder="utm_source (e.g. postiz)" value={utmSource} onChange={(e) => setUtmSource(e.target.value)} />
                  <input className="input text-xs" placeholder="utm_medium (e.g. social)" value={utmMedium} onChange={(e) => setUtmMedium(e.target.value)} />
                  <input className="input text-xs" placeholder="utm_campaign" value={utmCampaign} onChange={(e) => setUtmCampaign(e.target.value)} />
                </div>
                <div className="flex justify-end">
                  <button type="submit" className="btn-primary text-xs">
                    <Save className="h-3.5 w-3.5" /> Save Workspace
                  </button>
                </div>
              </form>

              {/* Change Password */}
              <form
                onSubmit={async (e) => {
                  e.preventDefault();
                  try {
                    await api.updatePassword(curPw, newPw);
                    setCurPw('');
                    setNewPw('');
                    toast('Password updated successfully', 'success');
                  } catch (err) {
                    toast(err instanceof Error ? err.message : 'Password change failed', 'error');
                  }
                }}
                className="space-y-3 rounded-2xl border border-subtle bg-elevated p-5"
              >
                <h3 className="text-sm font-bold text-fg">Change Password</h3>
                <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                  <input type="password" required className="input text-xs" placeholder="Current password" value={curPw} onChange={(e) => setCurPw(e.target.value)} />
                  <input type="password" required minLength={8} className="input text-xs" placeholder="New password (8+ chars)" value={newPw} onChange={(e) => setNewPw(e.target.value)} />
                </div>
                <div className="flex justify-end">
                  <button type="submit" className="btn-secondary text-xs">Update Password</button>
                </div>
              </form>
            </div>
          )}

          {section === 'providers' && (<div className="space-y-6"><ProviderSetupPanel /><FacebookPermanentPanel /></div>)}

          {section === 'team' && (
            <div className="space-y-5">
              <form
                onSubmit={async (e) => {
                  e.preventDefault();
                  try {
                    const res = await api.inviteMember({
                      email: inviteEmail.trim(),
                      role: inviteRole,
                      customer_ids: inviteCustomerIds.length > 0 ? inviteCustomerIds : null,
                    });
                    setLastInviteToken(res.invite_token);
                    setInviteEmail('');
                    toast('Invitation created!', 'success');
                    const t = await api.getTeam();
                    setMembers(t.members || []);
                    setInvitations(t.invitations || []);
                  } catch (err) {
                    toast(err instanceof Error ? err.message : 'Invite failed', 'error');
                  }
                }}
                className="space-y-3 rounded-2xl border border-subtle bg-elevated p-4"
              >
                <h3 className="flex items-center gap-2 text-sm font-bold text-fg">
                  <UserPlus className="h-4 w-4 text-brand" /> Invite Team Member (6-Role RBAC + Client ACL)
                </h3>
                <div className="grid grid-cols-1 gap-2 sm:grid-cols-3">
                  <input type="email" required className="input text-xs" placeholder="teammate@agency.com" value={inviteEmail} onChange={(e) => setInviteEmail(e.target.value)} />
                  <select className="input text-xs" value={inviteRole} onChange={(e) => setInviteRole(e.target.value as Role)}>
                    {ROLES.map((r) => (
                      <option key={r} value={r}>{r}</option>
                    ))}
                  </select>
                  <button type="submit" className="btn-primary text-xs">Generate Invite Link</button>
                </div>
                {customers.length > 0 && (
                  <div className="flex flex-wrap items-center gap-1.5 text-xs">
                    <span className="text-muted">Scope to Clients (optional):</span>
                    {customers.map((c) => {
                      const on = inviteCustomerIds.includes(c.id);
                      return (
                        <button
                          key={c.id}
                          type="button"
                          onClick={() => setInviteCustomerIds((p) => (on ? p.filter((x) => x !== c.id) : [...p, c.id]))}
                          className={`rounded-lg border px-2 py-0.5 text-[11px] ${
                            on ? 'border-brand bg-brand-soft text-brand-softText' : 'border-subtle bg-panel text-muted'
                          }`}
                        >
                          {c.name}
                        </button>
                      );
                    })}
                  </div>
                )}
                {lastInviteToken && (
                  <div className="flex items-center justify-between gap-2 rounded-xl border border-brand/40 bg-brand-soft p-3 text-xs">
                    <code className="truncate text-fg">{`${window.location.origin}/invite/${lastInviteToken}`}</code>
                    <button
                      type="button"
                      onClick={() => {
                        void navigator.clipboard?.writeText(`${window.location.origin}/invite/${lastInviteToken}`);
                        toast('Invite link copied!', 'success');
                      }}
                      className="btn-secondary shrink-0 px-2 py-1 text-xs"
                    >
                      <Copy className="h-3.5 w-3.5" /> Copy
                    </button>
                  </div>
                )}
              </form>

              {/* Members */}
              <div className="rounded-2xl border border-subtle bg-elevated p-4">
                <h3 className="mb-3 text-sm font-bold text-fg">Workspace Members ({members.length})</h3>
                <div className="divide-y divide-hairline">
                  {members.map((m) => (
                    <div key={m.id} className="flex flex-wrap items-center justify-between gap-2 py-2.5 text-xs">
                      <div>
                        <p className="font-bold text-fg">{m.name || m.email}</p>
                        <p className="text-muted">{m.email}</p>
                      </div>
                      <div className="flex items-center gap-2">
                        <select
                          className="input w-36 py-1 text-xs"
                          value={m.role}
                          onChange={async (e) => {
                            try {
                              await api.updateTeamMember(m.id, { role: e.target.value as Role });
                              toast('Role updated', 'success');
                              const t = await api.getTeam();
                              setMembers(t.members || []);
                            } catch (err) {
                              toast(err instanceof Error ? err.message : 'Role update failed', 'error');
                            }
                          }}
                        >
                          {ROLES.map((r) => (
                            <option key={r} value={r}>{r}</option>
                          ))}
                        </select>
                        <button
                          type="button"
                          onClick={async () => {
                            if (!window.confirm(`Remove ${m.email} from workspace?`)) return;
                            try {
                              await api.removeTeamMember(m.id);
                              setMembers((prev) => prev.filter((x) => x.id !== m.id));
                              toast('Member removed', 'success');
                            } catch (err) {
                              toast(err instanceof Error ? err.message : 'Remove failed', 'error');
                            }
                          }}
                          className="btn-danger px-2 py-1"
                        >
                          <Trash2 className="h-3.5 w-3.5" />
                        </button>
                      </div>
                    </div>
                  ))}
                </div>
              </div>

              {invitations.length > 0 && (
                <div className="rounded-2xl border border-subtle bg-elevated p-4">
                  <h3 className="mb-2 text-sm font-bold text-fg">Pending Invitations</h3>
                  <div className="space-y-1.5 text-xs">
                    {invitations.map((inv) => (
                      <div key={inv.id} className="flex justify-between rounded-lg bg-panel px-3 py-2">
                        <span>{inv.email} · <strong>{inv.role}</strong></span>
                        <span className="text-muted">Expires {formatShortDateTime(inv.expires_at)}</span>
                      </div>
                    ))}
                  </div>
                </div>
              )}
            </div>
          )}

          {section === 'signatures' && (
            <div className="space-y-4">
              <form
                onSubmit={async (e) => {
                  e.preventDefault();
                  try {
                    await api.createSignature({ name: sigName.trim(), content: sigContent, auto_add: sigAuto });
                    setSigName('');
                    setSigContent('');
                    setSigAuto(false);
                    const r = await api.listSignatures();
                    setSignatures(r.signatures || []);
                    toast('Signature saved', 'success');
                  } catch (err) {
                    toast(err instanceof Error ? err.message : 'Failed to save signature', 'error');
                  }
                }}
                className="space-y-3 rounded-2xl border border-subtle bg-elevated p-4"
              >
                <h3 className="text-sm font-bold text-fg">Create Reusable Signature</h3>
                <input className="input text-xs" placeholder="Signature Name (e.g. Newsletter CTA)" value={sigName} onChange={(e) => setSigName(e.target.value)} required />
                <textarea rows={3} className="input text-xs" placeholder="Subscribe at https://example.com" value={sigContent} onChange={(e) => setSigContent(e.target.value)} required />
                <label className="flex items-center gap-2 text-xs text-fg">
                  <input type="checkbox" checked={sigAuto} onChange={(e) => setSigAuto(e.target.checked)} className="h-4 w-4 accent-brand" />
                  Auto-add to new posts in Composer
                </label>
                <button type="submit" className="btn-primary text-xs"><Plus className="h-3.5 w-3.5" /> Add Signature</button>
              </form>
              <div className="space-y-2">
                {signatures.map((s) => (
                  <div key={s.id} className="flex items-start justify-between gap-2 rounded-2xl border border-subtle bg-elevated p-4 text-xs">
                    <div>
                      <p className="font-bold text-fg">
                        {s.name}{' '}
                        {s.auto_add && <span className="ml-1 rounded bg-brand-soft px-1.5 py-0.5 text-[10px] text-brand-softText">AUTO</span>}
                      </p>
                      <p className="mt-1 whitespace-pre-wrap text-muted">{s.content}</p>
                    </div>
                    <button
                      type="button"
                      onClick={async () => {
                        await api.deleteSignature(s.id);
                        setSignatures((p) => p.filter((x) => x.id !== s.id));
                      }}
                      className="btn-danger px-2 py-1"
                    >
                      <Trash2 className="h-3.5 w-3.5" />
                    </button>
                  </div>
                ))}
              </div>
            </div>
          )}

          {section === 'templates' && (
            <div className="space-y-4">
              <form
                onSubmit={async (e) => {
                  e.preventDefault();
                  try {
                    await api.createSet({ name: templateName.trim(), category: setCategory, content: { text: setBody } });
                    setTemplateName('');
                    setSetBody('');
                    const r = await api.listSets();
                    setSets(r.sets || []);
                    toast('Template / Hashtag set saved', 'success');
                  } catch (err) {
                    toast(err instanceof Error ? err.message : 'Failed to save set', 'error');
                  }
                }}
                className="space-y-3 rounded-2xl border border-subtle bg-elevated p-4"
              >
                <h3 className="text-sm font-bold text-fg">Create Template / Hashtag Set (supports {`{{variables}}`})</h3>
                <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
                  <input className="input text-xs" placeholder="Name (e.g. Product Launch Template)" value={templateName} onChange={(e) => setTemplateName(e.target.value)} required />
                  <select className="input text-xs" value={setCategory} onChange={(e) => setSetCategory(e.target.value as ContentSet['category'])}>
                    <option value="template">Post Template</option>
                    <option value="hashtags">Hashtag Group</option>
                    <option value="snippet">Snippet</option>
                    <option value="channel_set">Channel Preset</option>
                  </select>
                </div>
                <textarea
                  rows={3}
                  className="input text-xs"
                  placeholder="Launching {{product}} today! Read more: {{link}} #buildinpublic"
                  value={setBody}
                  onChange={(e) => setSetBody(e.target.value)}
                  required
                />
                <button type="submit" className="btn-primary text-xs"><Plus className="h-3.5 w-3.5" /> Save Set</button>
              </form>
              <div className="space-y-2">
                {sets.map((s) => (
                  <div key={s.id} className="flex items-start justify-between gap-2 rounded-2xl border border-subtle bg-elevated p-4 text-xs">
                    <div>
                      <p className="font-bold text-fg">
                        {s.name} <span className="ml-1 rounded bg-panel px-1.5 py-0.5 text-[10px] uppercase text-muted">{s.category}</span>
                      </p>
                      <p className="mt-1 whitespace-pre-wrap text-muted">
                        {typeof s.content === 'string' ? s.content : String((s.content as Record<string, unknown>)?.text ?? JSON.stringify(s.content))}
                      </p>
                    </div>
                    <button
                      type="button"
                      onClick={async () => {
                        await api.deleteSet(s.id);
                        setSets((p) => p.filter((x) => x.id !== s.id));
                      }}
                      className="btn-danger px-2 py-1"
                    >
                      <Trash2 className="h-3.5 w-3.5" />
                    </button>
                  </div>
                ))}
              </div>
            </div>
          )}

          {section === 'webhooks' && <WebhooksPanel />}

          {section === 'shortlinks' && (
            <div className="space-y-4">
              <form
                onSubmit={async (e) => {
                  e.preventDefault();
                  try {
                    await api.createShortLink({ target_url: slTarget.trim(), custom_code: slCode.trim() || undefined });
                    setSlTarget('');
                    setSlCode('');
                    const r = await api.listShortLinks();
                    setShortLinks(r.links || []);
                    toast('Short link created', 'success');
                  } catch (err) {
                    toast(err instanceof Error ? err.message : 'Failed to create short link', 'error');
                  }
                }}
                className="space-y-3 rounded-2xl border border-subtle bg-elevated p-4"
              >
                <h3 className="text-sm font-bold text-fg">Built-in Short Link Redirector (<code>/s/:code</code>)</h3>
                <div className="grid grid-cols-1 gap-2 sm:grid-cols-3">
                  <input type="url" required className="input text-xs sm:col-span-2" placeholder="https://yourblog.com/launch-post" value={slTarget} onChange={(e) => setSlTarget(e.target.value)} />
                  <input className="input text-xs" placeholder="Custom slug (optional)" value={slCode} onChange={(e) => setSlCode(e.target.value)} />
                </div>
                <button type="submit" className="btn-primary text-xs"><Link2 className="h-3.5 w-3.5" /> Create Short Link</button>
              </form>

              <div className="overflow-x-auto rounded-2xl border border-subtle bg-elevated p-4">
                <table className="w-full text-left text-xs">
                  <thead className="border-b border-hairline text-[11px] text-muted">
                    <tr>
                      <th className="py-2">Short URL</th>
                      <th className="py-2">Target</th>
                      <th className="py-2 text-right">Clicks</th>
                      <th className="py-2 text-right">Actions</th>
                    </tr>
                  </thead>
                  <tbody className="divide-y divide-hairline">
                    {shortLinks.map((sl) => {
                      const url = sl.short_url || `${window.location.origin}/s/${sl.code}`;
                      return (
                        <tr key={sl.id}>
                          <td className="py-2.5 font-mono font-semibold text-brand-softText">{url}</td>
                          <td className="max-w-xs truncate py-2.5 text-muted">{sl.target_url}</td>
                          <td className="py-2.5 text-right font-bold text-fg">{sl.clicks}</td>
                          <td className="py-2.5 text-right">
                            <button
                              type="button"
                              onClick={() => {
                                void navigator.clipboard?.writeText(url);
                                toast('Short URL copied', 'success');
                              }}
                              className="mr-2 text-muted hover:text-fg"
                            >
                              <Copy className="inline h-3.5 w-3.5" />
                            </button>
                            <button
                              type="button"
                              onClick={async () => {
                                await api.deleteShortLink(sl.id);
                                setShortLinks((p) => p.filter((x) => x.id !== sl.id));
                              }}
                              className="text-red-400 hover:text-red-300"
                            >
                              <Trash2 className="inline h-3.5 w-3.5" />
                            </button>
                          </td>
                        </tr>
                      );
                    })}
                  </tbody>
                </table>
              </div>
            </div>
          )}

          {section === 'api' && (
            <div className="space-y-5">
              <div className="rounded-2xl border border-subtle bg-elevated p-5">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <div>
                    <h3 className="text-sm font-bold text-fg">Public REST API v1 Key</h3>
                    <p className="text-xs text-muted">
                      Keys are stored hashed (SHA-256). Active prefix:{' '}
                      <code className="font-mono text-fg">{org?.api_key_prefix || 'Not generated'}</code>
                    </p>
                  </div>
                  {!confirmRotateKey ? (
                    <button
                      type="button"
                      disabled={rotatingKey}
                      onClick={() => {
                        if (org?.api_key_prefix) {
                          setConfirmRotateKey(true);
                          setApiKeyError(null);
                        } else {
                          void handleRotateApiKey();
                        }
                      }}
                      className="btn-primary text-xs"
                    >
                      <RefreshCw className={`h-3.5 w-3.5 ${rotatingKey ? 'animate-spin' : ''}`} />
                      {rotatingKey
                        ? 'Generating...'
                        : org?.api_key_prefix
                          ? 'Rotate API Key'
                          : 'Generate API Key'}
                    </button>
                  ) : (
                    <div className="flex flex-wrap items-center gap-2">
                      <span className="text-xs font-medium text-amber-400">
                        Existing key will stop working immediately.
                      </span>
                      <button
                        type="button"
                        disabled={rotatingKey}
                        onClick={() => void handleRotateApiKey()}
                        className="btn-primary text-xs"
                      >
                        <RefreshCw className={`h-3.5 w-3.5 ${rotatingKey ? 'animate-spin' : ''}`} />
                        {rotatingKey ? 'Rotating...' : 'Confirm Rotate'}
                      </button>
                      <button
                        type="button"
                        disabled={rotatingKey}
                        onClick={() => setConfirmRotateKey(false)}
                        className="btn-secondary text-xs"
                      >
                        Cancel
                      </button>
                    </div>
                  )}
                </div>

                {apiKeyError && (
                  <div className="mt-3 rounded-xl border border-red-500/40 bg-red-500/10 p-3 text-xs text-red-400">
                    {apiKeyError}
                  </div>
                )}

                {newApiKey && (
                  <div className="mt-4 flex flex-wrap items-center justify-between gap-3 rounded-xl border border-emerald-500/40 bg-emerald-500/10 p-3.5 text-xs">
                    <div className="min-w-0 flex-1">
                      <p className="font-bold text-emerald-400">New API Key (shown once — save securely!)</p>
                      <code className="mt-1 block break-all select-all font-mono text-fg">{newApiKey}</code>
                    </div>
                    <button
                      type="button"
                      onClick={() => void copyApiKey(newApiKey)}
                      className="btn-secondary shrink-0 text-xs"
                    >
                      <Copy className="h-3.5 w-3.5" /> Copy
                    </button>
                  </div>
                )}

                <div className="mt-5 space-y-4">
                  <div className="rounded-xl border border-brand/30 bg-brand-soft/40 p-3.5 text-xs text-fg">
                    <p className="font-bold">Unattended Direct Video Upload &amp; Auto-Scheduling</p>
                    <p className="mt-1 text-muted">
                      Send videos or images directly from scripts, n8n, or CLI using your API key (no browser login or approval prompt).
                      Scheduled posts are stored in R2 + D1 and published automatically in the cloud even when your PC is off.
                    </p>
                  </div>

                  {/* 1. List Channels */}
                  <div className="space-y-1.5">
                    <div className="flex items-center justify-between gap-2">
                      <p className="text-xs font-bold text-fg">1. List Connected Channels (get integration IDs)</p>
                      <button
                        type="button"
                        onClick={() => {
                          const cmd = `curl -H "Authorization: Bearer ${newApiKey || '<YOUR_ORG_API_KEY>'}" \\\n  "${window.location.origin}/public/v1/integrations"`;
                          void navigator.clipboard?.writeText(cmd);
                          toast('Copied channels cURL!', 'success');
                        }}
                        className="btn-secondary px-2 py-1 text-[11px]"
                      >
                        <Copy className="h-3 w-3" /> Copy
                      </button>
                    </div>
                    <pre className="overflow-x-auto rounded-xl border border-subtle bg-panel p-3 font-mono text-[11px] text-muted">
{`curl -H "Authorization: Bearer ${newApiKey || '<YOUR_ORG_API_KEY>'}" \\
  "${window.location.origin}/public/v1/integrations"`}
                    </pre>
                  </div>

                  {/* 2. One-Shot Direct Upload + Schedule */}
                  <div className="space-y-1.5">
                    <div className="flex items-center justify-between gap-2">
                      <p className="text-xs font-bold text-fg">2. Direct Video Upload + Auto-Schedule (1 Command, up to 50 MiB)</p>
                      <button
                        type="button"
                        onClick={() => {
                          const cmd = `curl -X POST "${window.location.origin}/public/v1/upload-and-schedule" \\\n  -H "Authorization: Bearer ${newApiKey || '<YOUR_ORG_API_KEY>'}" \\\n  -F "file=@video.mp4" \\\n  -F "content=My automated video post!" \\\n  -F "integration_ids=all" \\\n  -F "mode=schedule"`;
                          void navigator.clipboard?.writeText(cmd);
                          toast('Copied upload-and-schedule cURL!', 'success');
                        }}
                        className="btn-secondary px-2 py-1 text-[11px]"
                      >
                        <Copy className="h-3 w-3" /> Copy
                      </button>
                    </div>
                    <pre className="overflow-x-auto rounded-xl border border-subtle bg-panel p-3 font-mono text-[11px] text-muted">
{`curl -X POST "${window.location.origin}/public/v1/upload-and-schedule" \\
  -H "Authorization: Bearer ${newApiKey || '<YOUR_ORG_API_KEY>'}" \\
  -F "file=@video.mp4" \\
  -F "content=My automated video post!" \\
  -F "integration_ids=all" \\
  -F "mode=schedule" \\
  # Optional: -F "publish_at=2026-12-20T14:00:00Z" (omit to auto-pick next slot)
  # Optional: -F "mode=now" to publish immediately, or -F "integration_ids=<ID1>,<ID2>"`}
                    </pre>
                  </div>

                  {/* 3. Raw Binary Upload */}
                  <div className="space-y-1.5">
                    <div className="flex items-center justify-between gap-2">
                      <p className="text-xs font-bold text-fg">3. Direct Media-Only Upload (multipart or raw binary)</p>
                      <button
                        type="button"
                        onClick={() => {
                          const cmd = `curl -X POST "${window.location.origin}/public/v1/upload?filename=video.mp4" \\\n  -H "Authorization: Bearer ${newApiKey || '<YOUR_ORG_API_KEY>'}" \\\n  -H "Content-Type: video/mp4" \\\n  --data-binary "@video.mp4"`;
                          void navigator.clipboard?.writeText(cmd);
                          toast('Copied direct upload cURL!', 'success');
                        }}
                        className="btn-secondary px-2 py-1 text-[11px]"
                      >
                        <Copy className="h-3 w-3" /> Copy
                      </button>
                    </div>
                    <pre className="overflow-x-auto rounded-xl border border-subtle bg-panel p-3 font-mono text-[11px] text-muted">
{`curl -X POST "${window.location.origin}/public/v1/upload?filename=video.mp4" \\
  -H "Authorization: Bearer ${newApiKey || '<YOUR_ORG_API_KEY>'}" \\
  -H "Content-Type: video/mp4" \\
  --data-binary "@video.mp4"`}
                    </pre>
                  </div>

                  {/* 4. Chunked Multipart Upload for Large Videos */}
                  <div className="space-y-1.5">
                    <div className="flex items-center justify-between gap-2">
                      <p className="text-xs font-bold text-fg">4. Large Videos (50–500+ MiB Chunked R2 Multipart Upload)</p>
                      <button
                        type="button"
                        onClick={() => {
                          const cmd = `# Step 1: Init\nINIT=$(curl -sS -X POST "${window.location.origin}/public/v1/media/multipart/init" \\\n  -H "Authorization: Bearer ${newApiKey || '<YOUR_ORG_API_KEY>'}" \\\n  -H "Content-Type: application/json" \\\n  -d '{"filename":"big-video.mp4","content_type":"video/mp4"}')\n# Step 2: Upload 10 MiB parts via PUT /public/v1/media/multipart/<upload_id>/part/<1..N>\n# Step 3: Complete & auto-schedule via POST /public/v1/media/multipart/<upload_id>/complete`;
                          void navigator.clipboard?.writeText(cmd);
                          toast('Copied chunked upload template!', 'success');
                        }}
                        className="btn-secondary px-2 py-1 text-[11px]"
                      >
                        <Copy className="h-3 w-3" /> Copy
                      </button>
                    </div>
                    <pre className="overflow-x-auto rounded-xl border border-subtle bg-panel p-3 font-mono text-[11px] text-muted">
{`# 1) Initialize upload (returns upload_id)
POST ${window.location.origin}/public/v1/media/multipart/init
  {"filename":"big-video.mp4","content_type":"video/mp4"}

# 2) Upload 10 MiB binary parts (each returns {part_number, etag})
PUT  ${window.location.origin}/public/v1/media/multipart/<upload_id>/part/1

# 3) Complete & optionally auto-schedule in one call
POST ${window.location.origin}/public/v1/media/multipart/<upload_id>/complete
  {"parts":[{"part_number":1,"etag":"..."}],"schedule":{"integration_ids":["all"],"content":"Caption","mode":"schedule"}}`}
                    </pre>
                  </div>

                  <a
                    href="/api/docs"
                    target="_blank"
                    rel="noreferrer"
                    className="inline-flex items-center gap-1.5 text-xs font-semibold text-brand-softText hover:underline"
                  >
                    <ExternalLink className="h-3.5 w-3.5" /> Open OpenAPI 3.1 Specification (/api/docs)
                  </a>
                </div>
              </div>
            </div>
          )}

          {section === 'admin' && <AdminOpsPanel />}
        </div>
      </div>
    </div>
  );
}
