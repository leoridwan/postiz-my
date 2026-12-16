import React, { createContext, useCallback, useContext, useEffect, useState } from 'react';
import { api, setActiveOrgId, setStoredToken } from '../lib/api';
import type {
  AnnouncementItem,
  AuthStatus,
  Organization,
  Role,
  User,
} from '../types/api';

interface AuthContextValue {
  loading: boolean;
  user: User | null;
  org: Organization | null;
  role: Role | null;
  organizations: Organization[];
  unreadNotifications: number;
  streakDays: number;
  authStatus: AuthStatus | null;
  announcements: AnnouncementItem[];
  refreshMe: () => Promise<void>;
  switchOrg: (orgId: string) => Promise<void>;
  loginSuccess: (token: string, orgId?: string) => Promise<void>;
  logout: () => Promise<void>;
  setUnreadNotifications: React.Dispatch<React.SetStateAction<number>>;
}

const AuthContext = createContext<AuthContextValue>({
  loading: true,
  user: null,
  org: null,
  role: null,
  organizations: [],
  unreadNotifications: 0,
  streakDays: 0,
  authStatus: null,
  announcements: [],
  refreshMe: async () => {},
  switchOrg: async () => {},
  loginSuccess: async () => {},
  logout: async () => {},
  setUnreadNotifications: () => {},
});

export function AuthProvider({ children }: { children: React.ReactNode }) {
  const [loading, setLoading] = useState(true);
  const [user, setUser] = useState<User | null>(null);
  const [org, setOrg] = useState<Organization | null>(null);
  const [role, setRole] = useState<Role | null>(null);
  const [organizations, setOrganizations] = useState<Organization[]>([]);
  const [unreadNotifications, setUnreadNotifications] = useState(0);
  const [streakDays, setStreakDays] = useState(0);
  const [authStatus, setAuthStatus] = useState<AuthStatus | null>(null);
  const [announcements, setAnnouncements] = useState<AnnouncementItem[]>([]);

  const loadMe = useCallback(async () => {
    try {
      const [statusRes, meRes] = await Promise.allSettled([api.authStatus(), api.me()]);
      if (statusRes.status === 'fulfilled') {
        setAuthStatus(statusRes.value);
      }
      if (meRes.status === 'fulfilled') {
        const data = meRes.value;
        setUser(data.user);
        setOrg(data.org);
        setRole(data.role);
        setOrganizations(Array.isArray(data.organizations) ? data.organizations : [data.org]);
        setUnreadNotifications(data.unread_notifications ?? 0);
        setStreakDays(data.streak_days ?? 0);
        if (data.org?.id) setActiveOrgId(data.org.id);

        try {
          const ann = await api.listAnnouncements();
          setAnnouncements(Array.isArray(ann.announcements) ? ann.announcements : []);
        } catch {
          setAnnouncements([]);
        }
      } else {
        setUser(null);
        setOrg(null);
        setRole(null);
        setOrganizations([]);
      }
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    void loadMe();
  }, [loadMe]);

  const switchOrg = useCallback(
    async (orgId: string) => {
      setActiveOrgId(orgId);
      await loadMe();
    },
    [loadMe]
  );

  const loginSuccess = useCallback(
    async (token: string, orgId?: string) => {
      setStoredToken(token);
      if (orgId) setActiveOrgId(orgId);
      await loadMe();
    },
    [loadMe]
  );

  const logout = useCallback(async () => {
    try {
      await api.logout();
    } catch {
      // ignore
    }
    setStoredToken(null);
    setActiveOrgId(null);
    setUser(null);
    setOrg(null);
    setRole(null);
    setOrganizations([]);
  }, []);

  return (
    <AuthContext.Provider
      value={{
        loading,
        user,
        org,
        role,
        organizations,
        unreadNotifications,
        streakDays,
        authStatus,
        announcements,
        refreshMe: loadMe,
        switchOrg,
        loginSuccess,
        logout,
        setUnreadNotifications,
      }}
    >
      {children}
    </AuthContext.Provider>
  );
}

export function useAuth() {
  return useContext(AuthContext);
}
