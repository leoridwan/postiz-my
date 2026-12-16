import React, { useEffect, useRef, useState } from 'react';
import {
  BarChart3,
  Bell,
  Bot,
  Calendar,
  CheckCheck,
  CheckCircle2,
  ChevronDown,
  Flame,
  Image as ImageIcon,
  LogOut,
  Menu,
  Moon,
  Plus,
  Settings,
  Sun,
  Workflow,
  X,
} from 'lucide-react';
import { useAuth } from '../context/AuthContext';
import { useTheme } from '../context/ThemeContext';
import { useToast } from '../context/ToastContext';
import { api } from '../lib/api';
import { formatShortDateTime } from '../lib/platforms';
import { navigate } from '../lib/router';
import type { NotificationItem } from '../types/api';

interface NavItem {
  path: string;
  label: string;
  icon: React.ComponentType<{ className?: string }>;
}

const PRIMARY_NAV: NavItem[] = [
  { path: '/launches', label: 'Calendar', icon: Calendar },
  { path: '/approvals', label: 'Approvals', icon: CheckCircle2 },
  { path: '/media', label: 'Media', icon: ImageIcon },
  { path: '/analytics', label: 'Analytics', icon: BarChart3 },
  { path: '/automations', label: 'Automations', icon: Workflow },
  { path: '/agents', label: 'AI Copilot', icon: Bot },
];

export function AppShell({
  pathname,
  title,
  onQuickCompose,
  children,
}: {
  pathname: string;
  title: string;
  onQuickCompose: () => void;
  children: React.ReactNode;
}) {
  const {
    user,
    org,
    role,
    organizations,
    unreadNotifications,
    streakDays,
    announcements,
    switchOrg,
    refreshMe,
    logout,
    setUnreadNotifications,
  } = useAuth();
  const { theme, toggleTheme } = useTheme();
  const { toast } = useToast();

  const [mobileMenuOpen, setMobileMenuOpen] = useState(false);
  const [orgMenuOpen, setOrgMenuOpen] = useState(false);
  const [newOrgOpen, setNewOrgOpen] = useState(false);
  const [newOrgName, setNewOrgName] = useState('');
  const [newOrgDesc, setNewOrgDesc] = useState('');
  const [creatingOrg, setCreatingOrg] = useState(false);

  const [notifOpen, setNotifOpen] = useState(false);
  const [notifications, setNotifications] = useState<NotificationItem[]>([]);
  const [loadingNotif, setLoadingNotif] = useState(false);

  const [userMenuOpen, setUserMenuOpen] = useState(false);
  const [dismissedAnn, setDismissedAnn] = useState<Record<string, boolean>>({});

  const orgRef = useRef<HTMLDivElement>(null);
  const notifRef = useRef<HTMLDivElement>(null);
  const userRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    const onDocClick = (e: MouseEvent) => {
      if (orgRef.current && !orgRef.current.contains(e.target as Node)) setOrgMenuOpen(false);
      if (notifRef.current && !notifRef.current.contains(e.target as Node)) setNotifOpen(false);
      if (userRef.current && !userRef.current.contains(e.target as Node)) setUserMenuOpen(false);
    };
    document.addEventListener('mousedown', onDocClick);
    return () => document.removeEventListener('mousedown', onDocClick);
  }, []);

  const isActive = (navPath: string) => {
    if (navPath === '/launches') return pathname === '/' || pathname === '/launches';
    return pathname === navPath || pathname.startsWith(`${navPath}/`);
  };

  const openNotifications = async () => {
    const next = !notifOpen;
    setNotifOpen(next);
    if (next) {
      setLoadingNotif(true);
      try {
        const res = await api.listNotifications();
        setNotifications(Array.isArray(res.notifications) ? res.notifications : []);
        setUnreadNotifications(res.unread_count ?? 0);
      } catch {
        // ignore
      } finally {
        setLoadingNotif(false);
      }
    }
  };

  const handleMarkAllRead = async () => {
    try {
      await api.readAllNotifications();
      setUnreadNotifications(0);
      setNotifications((prev) => prev.map((n) => ({ ...n, read_at: n.read_at || new Date().toISOString() })));
      toast('All notifications marked read', 'success');
    } catch (e) {
      toast(e instanceof Error ? e.message : 'Failed to mark notifications read', 'error');
    }
  };

  const handleCreateOrg = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!newOrgName.trim()) return;
    setCreatingOrg(true);
    try {
      const res = await api.createOrg({ name: newOrgName.trim(), description: newOrgDesc.trim() || undefined });
      toast(`Workspace "${res.org.name}" created`, 'success');
      setNewOrgOpen(false);
      setNewOrgName('');
      setNewOrgDesc('');
      await switchOrg(res.org.id);
      await refreshMe();
    } catch (err) {
      toast(err instanceof Error ? err.message : 'Failed to create workspace', 'error');
    } finally {
      setCreatingOrg(false);
    }
  };

  const activeAnnouncements = announcements.filter((a) => !dismissedAnn[a.id]);

  return (
    <div className="flex h-screen w-full flex-col overflow-hidden bg-canvas text-fg lg:flex-row lg:gap-2 lg:p-3">
      {/* Desktop Left Icon Rail (80px) */}
      <aside className="hidden w-[80px] shrink-0 flex-col items-center justify-between rounded-shell border border-subtle bg-panel py-4 lg:flex">
        <div className="flex flex-col items-center gap-3">
          {/* Brand Logo */}
          <button
            type="button"
            onClick={() => navigate('/launches')}
            className="group flex h-11 w-11 items-center justify-center rounded-xl bg-brand text-white shadow-md shadow-brand/30 transition hover:scale-105"
            title="postiz-my"
          >
            <svg viewBox="0 0 24 24" className="h-6 w-6 fill-none stroke-current" strokeWidth="2.2">
              <path d="M5 19V6a2 2 0 0 1 2-2h6a5 5 0 0 1 0 10H5" strokeLinecap="round" strokeLinejoin="round" />
              <circle cx="17.5" cy="17.5" r="2.5" fill="currentColor" stroke="none" />
            </svg>
          </button>

          <div className="my-1 h-px w-8 bg-hairline" />

          <nav className="flex flex-col items-center gap-1.5" aria-label="Main navigation">
            {PRIMARY_NAV.map((item) => {
              const Icon = item.icon;
              const active = isActive(item.path);
              return (
                <button
                  key={item.path}
                  type="button"
                  onClick={() => navigate(item.path)}
                  title={item.label}
                  className={`group relative flex h-12 w-12 flex-col items-center justify-center rounded-xl transition ${
                    active
                      ? 'bg-brand-soft text-brand-softText'
                      : 'text-muted hover:bg-hover hover:text-fg'
                  }`}
                >
                  <Icon className="h-5 w-5" />
                  <span className="mt-0.5 text-[9px] font-semibold leading-none">{item.label.split(' ')[0]}</span>
                </button>
              );
            })}
          </nav>
        </div>

        <div className="flex flex-col items-center gap-2">
          <button
            type="button"
            onClick={() => navigate('/settings')}
            title="Settings"
            className={`flex h-12 w-12 flex-col items-center justify-center rounded-xl transition ${
              isActive('/settings')
                ? 'bg-brand-soft text-brand-softText'
                : 'text-muted hover:bg-hover hover:text-fg'
            }`}
          >
            <Settings className="h-5 w-5" />
            <span className="mt-0.5 text-[9px] font-semibold leading-none">Settings</span>
          </button>
        </div>
      </aside>

      {/* Mobile Slide-Over Drawer */}
      {mobileMenuOpen && (
        <div className="fixed inset-0 z-50 flex lg:hidden">
          <div
            className="fixed inset-0 bg-black/60 backdrop-blur-sm"
            onClick={() => setMobileMenuOpen(false)}
          />
          <div className="relative z-10 flex w-72 max-w-[82vw] flex-col justify-between border-r border-subtle bg-panel p-4 shadow-2xl">
            <div>
              <div className="flex items-center justify-between pb-4">
                <div className="flex items-center gap-2.5">
                  <span className="flex h-9 w-9 items-center justify-center rounded-xl bg-brand text-white font-bold">
                    P
                  </span>
                  <div>
                    <p className="text-sm font-bold text-fg">postiz-my</p>
                    <p className="text-[11px] text-muted">{org?.name ?? 'Workspace'}</p>
                  </div>
                </div>
                <button
                  type="button"
                  onClick={() => setMobileMenuOpen(false)}
                  className="rounded-lg p-2 text-muted hover:bg-hover hover:text-fg"
                >
                  <X className="h-5 w-5" />
                </button>
              </div>
              <nav className="mt-2 flex flex-col gap-1">
                {[...PRIMARY_NAV, { path: '/settings', label: 'Settings', icon: Settings }].map((item) => {
                  const Icon = item.icon;
                  const active = isActive(item.path);
                  return (
                    <button
                      key={item.path}
                      type="button"
                      onClick={() => {
                        navigate(item.path);
                        setMobileMenuOpen(false);
                      }}
                      className={`flex items-center gap-3 rounded-xl px-3.5 py-2.5 text-sm font-medium transition ${
                        active ? 'bg-brand-soft text-brand-softText' : 'text-muted hover:bg-hover hover:text-fg'
                      }`}
                    >
                      <Icon className="h-4 w-4" />
                      {item.label}
                    </button>
                  );
                })}
              </nav>
            </div>
            <div className="border-t border-hairline pt-3">
              <button
                type="button"
                onClick={() => {
                  setMobileMenuOpen(false);
                  void logout();
                }}
                className="flex w-full items-center gap-2.5 rounded-xl px-3.5 py-2.5 text-sm font-medium text-red-400 hover:bg-red-500/10"
              >
                <LogOut className="h-4 w-4" /> Sign out
              </button>
            </div>
          </div>
        </div>
      )}

      {/* Main Rounded Card Shell */}
      <div className="flex min-h-0 flex-1 flex-col overflow-hidden bg-panel lg:rounded-shell lg:border lg:border-subtle">
        {/* Global Announcements Banner */}
        {activeAnnouncements.map((ann) => (
          <div
            key={ann.id}
            className={`flex items-center justify-between gap-3 border-b px-4 py-2 text-xs font-medium ${
              ann.color === 'ERROR'
                ? 'border-red-500/30 bg-red-500/15 text-red-300'
                : ann.color === 'WARNING'
                  ? 'border-amber-500/30 bg-amber-500/15 text-amber-300'
                  : 'border-brand/30 bg-brand-soft text-brand-softText'
            }`}
          >
            <div className="truncate">
              <strong className="mr-2">{ann.title}</strong>
              <span>{ann.description}</span>
            </div>
            <button
              type="button"
              onClick={() => setDismissedAnn((prev) => ({ ...prev, [ann.id]: true }))}
              className="shrink-0 rounded p-0.5 hover:bg-black/15"
            >
              <X className="h-3.5 w-3.5" />
            </button>
          </div>
        ))}

        {/* Top Bar (72px desktop / 60px mobile) */}
        <header className="flex h-[60px] shrink-0 items-center justify-between gap-2 border-b border-hairline px-3 lg:h-[72px] lg:px-6">
          <div className="flex min-w-0 items-center gap-2.5">
            <button
              type="button"
              onClick={() => setMobileMenuOpen(true)}
              className="rounded-lg p-2 text-muted hover:bg-hover hover:text-fg lg:hidden"
              aria-label="Open menu"
            >
              <Menu className="h-5 w-5" />
            </button>
            <h1 className="truncate text-lg font-bold tracking-tight text-fg lg:text-2xl">{title}</h1>
          </div>

          <div className="flex shrink-0 items-center gap-1.5 lg:gap-2.5">
            {/* Posting Streak Pill */}
            <div
              className="hidden items-center gap-1.5 rounded-full border border-amber-500/30 bg-amber-500/10 px-3 py-1 text-xs font-semibold text-amber-400 sm:flex"
              title="Consecutive publishing streak"
            >
              <Flame className="h-3.5 w-3.5" />
              <span>{streakDays}d streak</span>
            </div>

            {/* Workspace Switcher */}
            <div className="relative" ref={orgRef}>
              <button
                type="button"
                onClick={() => setOrgMenuOpen((v) => !v)}
                className="flex max-w-[150px] items-center gap-1.5 rounded-lg border border-subtle bg-elevated px-2.5 py-1.5 text-xs font-semibold text-fg transition hover:bg-hover sm:max-w-[200px]"
              >
                <span className="flex h-5 w-5 shrink-0 items-center justify-center rounded bg-brand text-[10px] font-bold text-white">
                  {(org?.name ?? 'W').slice(0, 1).toUpperCase()}
                </span>
                <span className="truncate">{org?.name ?? 'Workspace'}</span>
                <ChevronDown className="h-3.5 w-3.5 shrink-0 text-muted" />
              </button>

              {orgMenuOpen && (
                <div className="absolute right-0 top-full z-40 mt-2 w-64 rounded-2xl border border-subtle bg-panel p-2 shadow-2xl">
                  <div className="px-2.5 py-1.5 text-[11px] font-semibold uppercase tracking-wider text-muted">
                    Workspaces
                  </div>
                  <div className="max-h-56 space-y-0.5 overflow-y-auto">
                    {organizations.map((o) => (
                      <button
                        key={o.id}
                        type="button"
                        onClick={async () => {
                          setOrgMenuOpen(false);
                          if (o.id !== org?.id) {
                            await switchOrg(o.id);
                            toast(`Switched to ${o.name}`, 'info');
                          }
                        }}
                        className={`flex w-full items-center justify-between rounded-xl px-2.5 py-2 text-left text-sm transition ${
                          o.id === org?.id ? 'bg-brand-soft font-semibold text-brand-softText' : 'text-fg hover:bg-hover'
                        }`}
                      >
                        <span className="truncate">{o.name}</span>
                        {o.role && (
                          <span className="ml-2 rounded bg-elevated px-1.5 py-0.5 text-[10px] text-muted">
                            {o.role}
                          </span>
                        )}
                      </button>
                    ))}
                  </div>
                  <div className="mt-1.5 border-t border-hairline pt-1.5">
                    <button
                      type="button"
                      onClick={() => {
                        setOrgMenuOpen(false);
                        setNewOrgOpen(true);
                      }}
                      className="flex w-full items-center gap-2 rounded-xl px-2.5 py-2 text-xs font-semibold text-brand-softText hover:bg-hover"
                    >
                      <Plus className="h-3.5 w-3.5" /> New Workspace
                    </button>
                  </div>
                </div>
              )}
            </div>

            {/* Dark/Light Toggle */}
            <button
              type="button"
              onClick={toggleTheme}
              className="flex h-9 w-9 items-center justify-center rounded-lg border border-subtle bg-elevated text-muted transition hover:bg-hover hover:text-fg"
              title={`Switch to ${theme === 'dark' ? 'light' : 'dark'} mode`}
              aria-label="Toggle theme"
            >
              {theme === 'dark' ? <Sun className="h-4 w-4" /> : <Moon className="h-4 w-4" />}
            </button>

            {/* Notifications Bell */}
            <div className="relative" ref={notifRef}>
              <button
                type="button"
                onClick={() => void openNotifications()}
                className="relative flex h-9 w-9 items-center justify-center rounded-lg border border-subtle bg-elevated text-muted transition hover:bg-hover hover:text-fg"
                aria-label="Notifications"
              >
                <Bell className="h-4 w-4" />
                {unreadNotifications > 0 && (
                  <span className="absolute -right-1 -top-1 flex h-4 min-w-[16px] items-center justify-center rounded-full bg-ai px-1 text-[10px] font-bold text-white">
                    {unreadNotifications > 9 ? '9+' : unreadNotifications}
                  </span>
                )}
              </button>

              {notifOpen && (
                <div className="absolute right-0 top-full z-40 mt-2 w-80 max-w-[90vw] rounded-2xl border border-subtle bg-panel p-3 shadow-2xl">
                  <div className="mb-2 flex items-center justify-between">
                    <span className="text-sm font-bold text-fg">Notifications</span>
                    <button
                      type="button"
                      onClick={() => void handleMarkAllRead()}
                      className="inline-flex items-center gap-1 text-xs font-medium text-brand-softText hover:underline"
                    >
                      <CheckCheck className="h-3.5 w-3.5" /> Mark all read
                    </button>
                  </div>
                  {loadingNotif ? (
                    <p className="py-6 text-center text-xs text-muted">Loading...</p>
                  ) : notifications.length === 0 ? (
                    <p className="py-6 text-center text-xs text-muted">You are all caught up!</p>
                  ) : (
                    <div className="max-h-80 space-y-1.5 overflow-y-auto">
                      {notifications.map((n) => (
                        <button
                          key={n.id}
                          type="button"
                          onClick={() => {
                            setNotifOpen(false);
                            if (n.link) navigate(n.link);
                          }}
                          className={`w-full rounded-xl border p-2.5 text-left transition hover:bg-hover ${
                            n.read_at ? 'border-transparent bg-elevated/40' : 'border-brand/30 bg-brand-soft/40'
                          }`}
                        >
                          <div className="flex items-center justify-between gap-2">
                            <span className="text-xs font-semibold text-fg">{n.title}</span>
                            <span className="text-[10px] text-muted">{formatShortDateTime(n.created_at)}</span>
                          </div>
                          <p className="mt-0.5 line-clamp-2 text-xs text-muted">{n.content}</p>
                        </button>
                      ))}
                    </div>
                  )}
                </div>
              )}
            </div>

            {/* User Menu */}
            <div className="relative" ref={userRef}>
              <button
                type="button"
                onClick={() => setUserMenuOpen((v) => !v)}
                className="flex h-9 items-center gap-2 rounded-lg border border-subtle bg-elevated px-2 text-xs font-semibold text-fg hover:bg-hover"
              >
                <span className="flex h-6 w-6 items-center justify-center rounded-full bg-brand text-[11px] font-bold text-white">
                  {(user?.name || user?.email || 'U').slice(0, 1).toUpperCase()}
                </span>
                <span className="hidden max-w-[100px] truncate md:inline">{user?.name || user?.email}</span>
              </button>

              {userMenuOpen && (
                <div className="absolute right-0 top-full z-40 mt-2 w-56 rounded-2xl border border-subtle bg-panel p-2 shadow-2xl">
                  <div className="border-b border-hairline px-2.5 py-2">
                    <p className="truncate text-sm font-semibold text-fg">{user?.name || 'User'}</p>
                    <p className="truncate text-xs text-muted">{user?.email}</p>
                    <div className="mt-1 flex items-center gap-1.5">
                      {role && (
                        <span className="rounded bg-brand-soft px-1.5 py-0.5 text-[10px] font-bold text-brand-softText">
                          {role}
                        </span>
                      )}
                      {user?.is_super_admin && (
                        <span className="rounded bg-ai/20 px-1.5 py-0.5 text-[10px] font-bold text-ai">
                          SUPERADMIN
                        </span>
                      )}
                    </div>
                  </div>
                  <button
                    type="button"
                    onClick={() => {
                      setUserMenuOpen(false);
                      navigate('/settings');
                    }}
                    className="mt-1 flex w-full items-center gap-2 rounded-xl px-2.5 py-2 text-xs font-medium text-fg hover:bg-hover"
                  >
                    <Settings className="h-3.5 w-3.5 text-muted" /> Workspace Settings
                  </button>
                  <button
                    type="button"
                    onClick={() => {
                      setUserMenuOpen(false);
                      void logout();
                    }}
                    className="flex w-full items-center gap-2 rounded-xl px-2.5 py-2 text-xs font-medium text-red-400 hover:bg-red-500/10"
                  >
                    <LogOut className="h-3.5 w-3.5" /> Sign Out
                  </button>
                </div>
              )}
            </div>
          </div>
        </header>

        {/* Main Workspace Body */}
        <main className="min-h-0 flex-1 overflow-auto pb-16 lg:pb-0">{children}</main>
      </div>

      {/* Mobile Bottom Tab Bar (< 1024px) */}
      <nav
        aria-label="Mobile navigation"
        className="fixed inset-x-0 bottom-0 z-30 flex h-16 items-center justify-around border-t border-subtle bg-panel/95 px-2 backdrop-blur-md lg:hidden"
      >
        <button
          type="button"
          onClick={() => navigate('/launches')}
          className={`flex flex-col items-center gap-0.5 px-2 py-1 text-[10px] font-semibold ${
            isActive('/launches') ? 'text-brand-softText' : 'text-muted'
          }`}
        >
          <Calendar className="h-5 w-5" />
          <span>Calendar</span>
        </button>
        <button
          type="button"
          onClick={() => navigate('/media')}
          className={`flex flex-col items-center gap-0.5 px-2 py-1 text-[10px] font-semibold ${
            isActive('/media') ? 'text-brand-softText' : 'text-muted'
          }`}
        >
          <ImageIcon className="h-5 w-5" />
          <span>Media</span>
        </button>
        <button
          type="button"
          onClick={onQuickCompose}
          className="-mt-4 flex h-12 w-12 items-center justify-center rounded-full bg-brand text-white shadow-lg shadow-brand/40"
          aria-label="Compose post"
        >
          <Plus className="h-6 w-6" />
        </button>
        <button
          type="button"
          onClick={() => navigate('/analytics')}
          className={`flex flex-col items-center gap-0.5 px-2 py-1 text-[10px] font-semibold ${
            isActive('/analytics') ? 'text-brand-softText' : 'text-muted'
          }`}
        >
          <BarChart3 className="h-5 w-5" />
          <span>Analytics</span>
        </button>
        <button
          type="button"
          onClick={() => setMobileMenuOpen(true)}
          className="flex flex-col items-center gap-0.5 px-2 py-1 text-[10px] font-semibold text-muted"
        >
          <Menu className="h-5 w-5" />
          <span>More</span>
        </button>
      </nav>

      {/* New Workspace Modal */}
      {newOrgOpen && (
        <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/60 p-4 backdrop-blur-sm">
          <form
            onSubmit={handleCreateOrg}
            className="w-full max-w-md rounded-modal border border-subtle bg-panel p-6 shadow-2xl"
          >
            <div className="mb-4 flex items-center justify-between">
              <h2 className="text-lg font-bold text-fg">Create New Workspace</h2>
              <button
                type="button"
                onClick={() => setNewOrgOpen(false)}
                className="rounded-lg p-1.5 text-muted hover:bg-hover hover:text-fg"
              >
                <X className="h-4 w-4" />
              </button>
            </div>
            <div className="space-y-3">
              <div>
                <label className="mb-1 block text-xs font-semibold text-muted">Workspace Name</label>
                <input
                  className="input"
                  placeholder="Acme Marketing Agency"
                  value={newOrgName}
                  onChange={(e) => setNewOrgName(e.target.value)}
                  required
                />
              </div>
              <div>
                <label className="mb-1 block text-xs font-semibold text-muted">Description (optional)</label>
                <input
                  className="input"
                  placeholder="Client channels & campaigns"
                  value={newOrgDesc}
                  onChange={(e) => setNewOrgDesc(e.target.value)}
                />
              </div>
            </div>
            <div className="mt-5 flex justify-end gap-2">
              <button type="button" onClick={() => setNewOrgOpen(false)} className="btn-secondary">
                Cancel
              </button>
              <button type="submit" disabled={creatingOrg} className="btn-primary">
                {creatingOrg ? 'Creating...' : 'Create Workspace'}
              </button>
            </div>
          </form>
        </div>
      )}
    </div>
  );
}
