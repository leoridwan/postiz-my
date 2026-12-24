import React, { useEffect, useState } from 'react';
import { Loader2 } from 'lucide-react';
import { AppShell } from './components/AppShell';
import { AuthViews, OAuthCallbackHandler } from './components/AuthViews';
import { ErrorBoundary } from './components/ErrorBoundary';
import { AuthProvider, useAuth } from './context/AuthContext';
import { ThemeProvider } from './context/ThemeContext';
import { ToastProvider, useToast } from './context/ToastContext';
import { api } from './lib/api';
import { navigate, useLocationPath } from './lib/router';
import { AgentsPage } from './pages/AgentsPage';
import { AnalyticsPage } from './pages/AnalyticsPage';
import { ApprovalsPage } from './pages/ApprovalsPage';
import { AutomationsPage } from './pages/AutomationsPage';
import { CalendarPage } from './pages/CalendarPage';
import { MediaPage } from './pages/MediaPage';
import { PublicReviewPage } from './pages/PublicReviewPage';
import { SettingsPage } from './pages/SettingsPage';

function InviteAcceptView({ token }: { token: string }) {
  const { refreshMe } = useAuth();
  const { toast } = useToast();
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    api
      .acceptInvite(token)
      .then(async (res) => {
        toast(`Joined workspace "${res.org.name}"!`, 'success');
        await refreshMe();
        navigate('/launches', true);
      })
      .catch((e) => setError(e instanceof Error ? e.message : 'Invitation could not be accepted'));
  }, [token, refreshMe, toast]);

  return (
    <div className="flex min-h-screen items-center justify-center bg-canvas p-4 text-fg">
      <div className="w-full max-w-md rounded-modal border border-subtle bg-panel p-6 text-center shadow-2xl">
        {error ? (
          <>
            <h2 className="text-base font-bold text-red-400">Invitation Error</h2>
            <p className="mt-2 text-xs text-muted">{error}</p>
            <button type="button" onClick={() => navigate('/launches', true)} className="btn-primary mt-4 text-xs">
              Go to App
            </button>
          </>
        ) : (
          <div className="flex flex-col items-center py-6">
            <Loader2 className="mb-3 h-7 w-7 animate-spin text-brand" />
            <p className="text-sm font-semibold">Accepting workspace invitation...</p>
          </div>
        )}
      </div>
    </div>
  );
}

function LegalPage({ kind }: { kind: 'privacy' | 'terms' }) {
  const privacy = kind === 'privacy';
  return (
    <div className="min-h-screen bg-canvas p-6 text-fg">
      <div className="mx-auto max-w-2xl space-y-4 text-sm leading-relaxed">
        <h1 className="text-xl font-bold">{privacy ? 'Privacy Policy' : 'Terms of Service'} — postiz-my</h1>
        <p>postiz-my (mcp.amarshop.win) is a private social media scheduling tool operated by its owner for their own Facebook Pages, YouTube channels and other connected accounts.</p>
        {privacy ? (<>
          <p>We store only what is needed to schedule and publish posts: account email, connected channel names/IDs, encrypted access tokens, and the media and captions the owner uploads. Tokens are encrypted at rest and are never sold or shared.</p>
          <p>Google user data (YouTube) is used only to upload and manage videos on the owner's own channel at the owner's instruction. Facebook data is used only to publish to the owner's own Pages.</p>
          <p>The owner can disconnect any channel at any time, which deletes its stored token. Contact: info@petcircle.bd</p>
        </>) : (<>
          <p>This tool is provided for the owner's own use. The owner is responsible for the content they schedule and for complying with each platform's terms (Meta, Google/YouTube, and others).</p>
          <p>No warranty is provided. Access may be revoked by the platform providers at any time. Contact: info@petcircle.bd</p>
        </>)}
      </div>
    </div>
  );
}

function AppRouter() {
  const { loading, user } = useAuth();
  const { pathname, search } = useLocationPath();
  const [composeSignal, setComposeSignal] = useState(0);
  const [composePrefill, setComposePrefill] = useState<string | undefined>(undefined);

  // 1. Public external client review page (/review/:token) — NO auth required!
  const reviewMatch = pathname.match(/^\/review\/([^/]+)$/);
  if (reviewMatch) {
    return (
      <ErrorBoundary section="Client Review">
        <PublicReviewPage token={decodeURIComponent(reviewMatch[1])} />
      </ErrorBoundary>
    );
  }

  if (pathname === '/privacy') return <LegalPage kind="privacy" />;
  if (pathname === '/terms') return <LegalPage kind="terms" />;

  // 2. Loading session state
  if (loading) {
    return (
      <div className="flex h-screen items-center justify-center bg-canvas text-fg">
        <div className="flex items-center gap-3 rounded-2xl border border-subtle bg-panel px-5 py-3.5 text-sm font-semibold shadow-xl">
          <Loader2 className="h-5 w-5 animate-spin text-brand" /> Loading postiz-my...
        </div>
      </div>
    );
  }

  // 3. Unauthenticated views
  if (!user) {
    return (
      <ErrorBoundary section="Authentication">
        <AuthViews pathname={pathname} />
      </ErrorBoundary>
    );
  }

  // 4. OAuth callback handler (/integrations/callback/:provider or /integrations/social/:provider)
  const oauthMatch = pathname.match(/^\/integrations\/(?:callback|social)\/([^/]+)$/);
  if (oauthMatch) {
    return (
      <ErrorBoundary section="OAuth Callback">
        <OAuthCallbackHandler providerId={decodeURIComponent(oauthMatch[1])} search={search} />
      </ErrorBoundary>
    );
  }

  // 5. Team Invite acceptance (/invite/:token)
  const inviteMatch = pathname.match(/^\/invite\/([^/]+)$/);
  if (inviteMatch) {
    return (
      <ErrorBoundary section="Invite">
        <InviteAcceptView token={decodeURIComponent(inviteMatch[1])} />
      </ErrorBoundary>
    );
  }

  const triggerCompose = (prefill?: string) => {
    setComposePrefill(prefill);
    setComposeSignal((s) => s + 1);
    if (pathname !== '/' && pathname !== '/launches') {
      navigate('/launches');
    }
  };

  let pageTitle = 'Calendar & Launches';
  let pageNode: React.ReactNode;

  if (pathname.startsWith('/approvals')) {
    pageTitle = 'Approvals & Review Links';
    pageNode = (
      <ErrorBoundary section="Approvals">
        <ApprovalsPage />
      </ErrorBoundary>
    );
  } else if (pathname.startsWith('/media')) {
    pageTitle = 'Media Library';
    pageNode = (
      <ErrorBoundary section="Media Library">
        <MediaPage />
      </ErrorBoundary>
    );
  } else if (pathname.startsWith('/analytics')) {
    pageTitle = 'Analytics';
    pageNode = (
      <ErrorBoundary section="Analytics">
        <AnalyticsPage />
      </ErrorBoundary>
    );
  } else if (pathname.startsWith('/automations')) {
    pageTitle = 'Automations Hub';
    pageNode = (
      <ErrorBoundary section="Automations">
        <AutomationsPage />
      </ErrorBoundary>
    );
  } else if (pathname.startsWith('/agents')) {
    pageTitle = 'AI Copilot';
    pageNode = (
      <ErrorBoundary section="AI Copilot">
        <AgentsPage onSendToComposer={(text) => triggerCompose(text)} />
      </ErrorBoundary>
    );
  } else if (pathname.startsWith('/settings')) {
    pageTitle = 'Settings';
    pageNode = (
      <ErrorBoundary section="Settings">
        <SettingsPage />
      </ErrorBoundary>
    );
  } else {
    pageTitle = 'Calendar & Launches';
    pageNode = (
      <ErrorBoundary section="Calendar">
        <CalendarPage
          externalComposeSignal={composeSignal}
          externalComposeContent={composePrefill}
          onClearExternalCompose={() => setComposePrefill(undefined)}
        />
      </ErrorBoundary>
    );
  }

  return (
    <AppShell pathname={pathname} title={pageTitle} onQuickCompose={() => triggerCompose()}>
      {pageNode}
    </AppShell>
  );
}

export function App() {
  return (
    <ThemeProvider>
      <ToastProvider>
        <AuthProvider>
          <ErrorBoundary section="Application">
            <AppRouter />
          </ErrorBoundary>
        </AuthProvider>
      </ToastProvider>
    </ThemeProvider>
  );
}
export default App;
