import React, { useEffect, useState } from 'react';
import { ArrowRight, CheckCircle2, Globe, KeyRound, Loader2, Moon, Sun } from 'lucide-react';
import { useAuth } from '../context/AuthContext';
import { useTheme } from '../context/ThemeContext';
import { useToast } from '../context/ToastContext';
import { api } from '../lib/api';
import { COMMON_TIMEZONES, detectBrowserTimezone } from '../lib/platforms';
import { navigate } from '../lib/router';

export function AuthViews({ pathname }: { pathname: string }) {
  const { authStatus, loginSuccess } = useAuth();
  const { theme, toggleTheme } = useTheme();
  const { toast } = useToast();

  const initialMode: 'login' | 'register' | 'forgot' =
    pathname === '/register'
      ? 'register'
      : pathname === '/forgot'
        ? 'forgot'
        : authStatus && !authStatus.has_users
          ? 'register'
          : 'login';

  const [mode, setMode] = useState<'login' | 'register' | 'forgot'>(initialMode);
  const [email, setEmail] = useState('');
  const [password, setPassword] = useState('');
  const [name, setName] = useState('');
  const [orgName, setOrgName] = useState('');
  const [timezone, setTimezone] = useState(() => detectBrowserTimezone());
  const [submitting, setSubmitting] = useState(false);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);

  // Forgot/reset state
  const [resetToken, setResetToken] = useState('');
  const [newPassword, setNewPassword] = useState('');
  const [resetStep, setResetStep] = useState<'request' | 'confirm'>('request');

  useEffect(() => {
    if (pathname === '/register') setMode('register');
    else if (pathname === '/forgot') setMode('forgot');
    else if (pathname === '/login') setMode('login');
    else if (authStatus && !authStatus.has_users) setMode('register');
  }, [pathname, authStatus]);

  const tzOptions = Array.from(new Set([timezone, ...COMMON_TIMEZONES]));

  const handleLogin = async (e: React.FormEvent) => {
    e.preventDefault();
    setErrorMsg(null);
    setSubmitting(true);
    try {
      const res = await api.login({ email: email.trim(), password });
      await loginSuccess(res.token, res.org?.id);
      toast(`Welcome back, ${res.user.name || res.user.email}!`, 'success');
      navigate('/launches', true);
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : 'Login failed');
    } finally {
      setSubmitting(false);
    }
  };

  const handleRegister = async (e: React.FormEvent) => {
    e.preventDefault();
    setErrorMsg(null);
    setSubmitting(true);
    try {
      const res = await api.register({
        email: email.trim(),
        password,
        name: name.trim(),
        org_name: orgName.trim() || undefined,
        timezone_name: timezone,
      });
      await loginSuccess(res.token, res.org?.id);
      toast('Account & workspace created!', 'success');
      navigate('/launches', true);
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : 'Registration failed');
    } finally {
      setSubmitting(false);
    }
  };

  const handleForgot = async (e: React.FormEvent) => {
    e.preventDefault();
    setErrorMsg(null);
    setSubmitting(true);
    try {
      const res = await api.forgotPassword(email.trim());
      if (res.reset_token_dev) {
        setResetToken(res.reset_token_dev);
        toast('Dev reset token auto-filled below', 'info');
      } else {
        toast('If an account exists, reset instructions were sent', 'success');
      }
      setResetStep('confirm');
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : 'Failed to request reset');
    } finally {
      setSubmitting(false);
    }
  };

  const handleResetConfirm = async (e: React.FormEvent) => {
    e.preventDefault();
    setErrorMsg(null);
    setSubmitting(true);
    try {
      await api.resetPassword(resetToken.trim(), newPassword);
      toast('Password updated! Please sign in.', 'success');
      setResetStep('request');
      setMode('login');
      navigate('/login');
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : 'Password reset failed');
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <div className="flex min-h-screen flex-col items-center justify-center bg-canvas px-4 py-10 text-fg">
      <div className="fixed right-4 top-4">
        <button
          type="button"
          onClick={toggleTheme}
          className="flex h-9 w-9 items-center justify-center rounded-lg border border-subtle bg-panel text-muted hover:bg-hover hover:text-fg"
          aria-label="Toggle theme"
        >
          {theme === 'dark' ? <Sun className="h-4 w-4" /> : <Moon className="h-4 w-4" />}
        </button>
      </div>

      <div className="w-full max-w-md rounded-modal border border-subtle bg-panel p-7 shadow-2xl">
        {/* Logo Header */}
        <div className="mb-6 flex flex-col items-center text-center">
          <div className="mb-3 flex h-12 w-12 items-center justify-center rounded-2xl bg-brand text-white shadow-lg shadow-brand/30">
            <svg viewBox="0 0 24 24" className="h-6 w-6 fill-none stroke-current" strokeWidth="2.2">
              <path d="M5 19V6a2 2 0 0 1 2-2h6a5 5 0 0 1 0 10H5" strokeLinecap="round" strokeLinejoin="round" />
              <circle cx="17.5" cy="17.5" r="2.5" fill="currentColor" stroke="none" />
            </svg>
          </div>
          <h1 className="text-xl font-bold tracking-tight text-fg">
            {mode === 'register'
              ? authStatus && !authStatus.has_users
                ? 'Set up your postiz-my instance'
                : 'Create your account'
              : mode === 'forgot'
                ? 'Reset your password'
                : 'Sign in to postiz-my'}
          </h1>
          <p className="mt-1 text-xs text-muted">
            {mode === 'register' && authStatus && !authStatus.has_users
              ? 'The first account automatically becomes SuperAdmin & Workspace Owner.'
              : 'Fast, single-binary open-source social media scheduler.'}
          </p>
        </div>

        {errorMsg && (
          <div className="mb-4 rounded-xl border border-red-500/30 bg-red-500/10 px-3.5 py-2.5 text-xs font-medium text-red-400">
            {errorMsg}
          </div>
        )}

        {mode === 'login' && (
          <form onSubmit={handleLogin} className="space-y-3.5">
            <div>
              <label className="mb-1 block text-xs font-semibold text-muted">Email</label>
              <input
                type="email"
                required
                autoComplete="email"
                className="input"
                placeholder="you@company.com"
                value={email}
                onChange={(e) => setEmail(e.target.value)}
              />
            </div>
            <div>
              <div className="mb-1 flex items-center justify-between">
                <label className="text-xs font-semibold text-muted">Password</label>
                <button
                  type="button"
                  onClick={() => {
                    setErrorMsg(null);
                    setMode('forgot');
                    navigate('/forgot');
                  }}
                  className="text-xs font-medium text-brand-softText hover:underline"
                >
                  Forgot password?
                </button>
              </div>
              <input
                type="password"
                required
                autoComplete="current-password"
                className="input"
                placeholder="••••••••"
                value={password}
                onChange={(e) => setPassword(e.target.value)}
              />
            </div>
            <button type="submit" disabled={submitting} className="btn-primary mt-2 w-full py-2.5">
              {submitting ? <Loader2 className="h-4 w-4 animate-spin" /> : <ArrowRight className="h-4 w-4" />}
              {submitting ? 'Signing in...' : 'Sign In'}
            </button>
          </form>
        )}

        {mode === 'register' && (
          <form onSubmit={handleRegister} className="space-y-3">
            <div>
              <label className="mb-1 block text-xs font-semibold text-muted">Full Name</label>
              <input
                type="text"
                required
                className="input"
                placeholder="Alex Rivera"
                value={name}
                onChange={(e) => setName(e.target.value)}
              />
            </div>
            <div>
              <label className="mb-1 block text-xs font-semibold text-muted">Email</label>
              <input
                type="email"
                required
                autoComplete="email"
                className="input"
                placeholder="alex@studio.io"
                value={email}
                onChange={(e) => setEmail(e.target.value)}
              />
            </div>
            <div>
              <label className="mb-1 block text-xs font-semibold text-muted">Password (min 8 chars)</label>
              <input
                type="password"
                required
                minLength={8}
                autoComplete="new-password"
                className="input"
                placeholder="Strong password"
                value={password}
                onChange={(e) => setPassword(e.target.value)}
              />
            </div>
            <div>
              <label className="mb-1 block text-xs font-semibold text-muted">Workspace Name</label>
              <input
                type="text"
                className="input"
                placeholder="My Brand / Agency"
                value={orgName}
                onChange={(e) => setOrgName(e.target.value)}
              />
            </div>
            <div>
              <label className="mb-1 flex items-center gap-1 text-xs font-semibold text-muted">
                <Globe className="h-3.5 w-3.5" /> IANA Timezone (auto-detected)
              </label>
              <select className="input" value={timezone} onChange={(e) => setTimezone(e.target.value)}>
                {tzOptions.map((tz) => (
                  <option key={tz} value={tz}>
                    {tz}
                  </option>
                ))}
              </select>
            </div>
            <button type="submit" disabled={submitting} className="btn-primary mt-2 w-full py-2.5">
              {submitting ? <Loader2 className="h-4 w-4 animate-spin" /> : <CheckCircle2 className="h-4 w-4" />}
              {submitting ? 'Creating account...' : 'Create Account & Workspace'}
            </button>
          </form>
        )}

        {mode === 'forgot' && (
          <div className="space-y-4">
            {resetStep === 'request' ? (
              <form onSubmit={handleForgot} className="space-y-3.5">
                <div>
                  <label className="mb-1 block text-xs font-semibold text-muted">Account Email</label>
                  <input
                    type="email"
                    required
                    className="input"
                    placeholder="you@company.com"
                    value={email}
                    onChange={(e) => setEmail(e.target.value)}
                  />
                </div>
                <button type="submit" disabled={submitting} className="btn-primary w-full py-2.5">
                  <KeyRound className="h-4 w-4" /> {submitting ? 'Sending...' : 'Request Reset Token'}
                </button>
              </form>
            ) : (
              <form onSubmit={handleResetConfirm} className="space-y-3.5">
                <div>
                  <label className="mb-1 block text-xs font-semibold text-muted">Reset Token</label>
                  <input
                    type="text"
                    required
                    className="input font-mono text-xs"
                    placeholder="Paste reset token"
                    value={resetToken}
                    onChange={(e) => setResetToken(e.target.value)}
                  />
                </div>
                <div>
                  <label className="mb-1 block text-xs font-semibold text-muted">New Password</label>
                  <input
                    type="password"
                    required
                    minLength={8}
                    className="input"
                    placeholder="New strong password"
                    value={newPassword}
                    onChange={(e) => setNewPassword(e.target.value)}
                  />
                </div>
                <button type="submit" disabled={submitting} className="btn-primary w-full py-2.5">
                  {submitting ? 'Updating...' : 'Set New Password'}
                </button>
              </form>
            )}
          </div>
        )}

        <div className="mt-5 border-t border-hairline pt-4 text-center text-xs text-muted">
          {mode === 'login' ? (
            authStatus?.registration_enabled !== false && (
              <>
                New here?{' '}
                <button
                  type="button"
                  onClick={() => {
                    setErrorMsg(null);
                    setMode('register');
                    navigate('/register');
                  }}
                  className="font-semibold text-brand-softText hover:underline"
                >
                  Create an account
                </button>
              </>
            )
          ) : (
            <>
              Already have an account?{' '}
              <button
                type="button"
                onClick={() => {
                  setErrorMsg(null);
                  setMode('login');
                  navigate('/login');
                }}
                className="font-semibold text-brand-softText hover:underline"
              >
                Sign in
              </button>
            </>
          )}
        </div>
      </div>

      <p className="mt-5 text-center text-[11px] text-muted">
        Open Source · Licensed under{' '}
        <a
          href={authStatus?.source_repo || 'https://github.com/leoridwan/postiz-my'}
          target="_blank"
          rel="noreferrer"
          className="underline hover:text-fg"
        >
          {authStatus?.license || 'AGPL-3.0-only'}
        </a>
      </p>
    </div>
  );
}

export function OAuthCallbackHandler({ providerId, search }: { providerId: string; search: string }) {
  const { toast } = useToast();
  const [status, setStatus] = useState<'connecting' | 'select_target' | 'error'>('connecting');
  const [error, setError] = useState('');
  const [integrationId, setIntegrationId] = useState<string | null>(null);
  const [targets, setTargets] = useState<Array<{ id: string; name: string; username?: string | null; picture_url?: string | null; metadata?: Record<string, unknown> }>>([]);
  const [selecting, setSelecting] = useState(false);

  useEffect(() => {
    const params = new URLSearchParams(search);
    const code = params.get('code') || '';
    const state = params.get('state') || '';
    const errParam = params.get('error_description') || params.get('error');
    if (errParam) {
      setError(errParam);
      setStatus('error');
      return;
    }
    if (!code) {
      setError('Missing OAuth authorization code.');
      setStatus('error');
      return;
    }

    (async () => {
      try {
        const res = await api.connectIntegration(providerId, { code, state });
        if (res.requires_target_selection && res.targets && res.targets.length > 0) {
          setIntegrationId(res.integration.id);
          setTargets(res.targets);
          setStatus('select_target');
        } else {
          toast(`Connected ${res.integration.name}!`, 'success');
          navigate('/launches', true);
        }
      } catch (e) {
        setError(e instanceof Error ? e.message : 'OAuth connection failed');
        setStatus('error');
      }
    })();
  }, [providerId, search, toast]);

  const handleSelectTarget = async (t: (typeof targets)[number]) => {
    if (!integrationId) return;
    setSelecting(true);
    try {
      await api.selectIntegrationTarget(integrationId, {
        target_id: t.id,
        name: t.name,
        username: t.username || undefined,
        picture_url: t.picture_url || undefined,
        metadata: t.metadata,
      });
      toast(`Connected ${t.name}!`, 'success');
      navigate('/launches', true);
    } catch (e) {
      setError(e instanceof Error ? e.message : 'Failed to select page/channel');
      setStatus('error');
    } finally {
      setSelecting(false);
    }
  };

  return (
    <div className="flex min-h-screen items-center justify-center bg-canvas p-4 text-fg">
      <div className="w-full max-w-md rounded-modal border border-subtle bg-panel p-6 shadow-2xl">
        {status === 'connecting' && (
          <div className="flex flex-col items-center py-8 text-center">
            <Loader2 className="mb-3 h-8 w-8 animate-spin text-brand" />
            <h2 className="text-base font-bold">Connecting {providerId}...</h2>
            <p className="mt-1 text-xs text-muted">Exchanging OAuth tokens securely with your backend.</p>
          </div>
        )}
        {status === 'select_target' && (
          <div>
            <h2 className="text-lg font-bold">Select Account / Page</h2>
            <p className="mt-1 text-xs text-muted">Choose which page, board, or channel to connect.</p>
            <div className="mt-4 space-y-2">
              {targets.map((t) => (
                <button
                  key={t.id}
                  type="button"
                  disabled={selecting}
                  onClick={() => void handleSelectTarget(t)}
                  className="flex w-full items-center justify-between rounded-xl border border-subtle bg-elevated p-3 text-left transition hover:border-brand hover:bg-hover"
                >
                  <div>
                    <p className="text-sm font-semibold text-fg">{t.name}</p>
                    {t.username && <p className="text-xs text-muted">@{t.username}</p>}
                  </div>
                  <ArrowRight className="h-4 w-4 text-muted" />
                </button>
              ))}
            </div>
          </div>
        )}
        {status === 'error' && (
          <div className="py-4 text-center">
            <h2 className="text-base font-bold text-red-400">Connection Failed</h2>
            <p className="mt-2 rounded-xl border border-red-500/30 bg-red-500/10 p-3 text-xs text-red-300">
              {error}
            </p>
            <button type="button" onClick={() => navigate('/launches', true)} className="btn-primary mt-4">
              Return to Calendar
            </button>
          </div>
        )}
      </div>
    </div>
  );
}
