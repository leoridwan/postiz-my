import type { PostState, ProviderCapabilities } from '../types/api';

export interface PlatformVisual {
  label: string;
  short: string;
  color: string;
}

export const PLATFORM_VISUALS: Record<string, PlatformVisual> = {
  x: { label: 'X (Twitter)', short: 'X', color: '#111111' },
  linkedin: { label: 'LinkedIn', short: 'in', color: '#0a66c2' },
  'linkedin-page': { label: 'LinkedIn Page', short: 'inP', color: '#0a66c2' },
  facebook: { label: 'Facebook Page', short: 'f', color: '#1877f2' },
  instagram: { label: 'Instagram', short: 'IG', color: '#e1306c' },
  'instagram-standalone': { label: 'Instagram Direct', short: 'IG', color: '#d62976' },
  threads: { label: 'Threads', short: '@', color: '#181818' },
  tiktok: { label: 'TikTok', short: 'TT', color: '#010101' },
  youtube: { label: 'YouTube', short: 'YT', color: '#ff0000' },
  pinterest: { label: 'Pinterest', short: 'P', color: '#e60023' },
  reddit: { label: 'Reddit', short: 'r/', color: '#ff4500' },
  bluesky: { label: 'Bluesky', short: 'BS', color: '#0085ff' },
  mastodon: { label: 'Mastodon', short: 'M', color: '#6364ff' },
  'mastodon-custom': { label: 'Mastodon Custom', short: 'M+', color: '#563acc' },
  discord: { label: 'Discord', short: 'DC', color: '#5865f2' },
  slack: { label: 'Slack', short: 'SL', color: '#4a154b' },
  telegram: { label: 'Telegram', short: 'TG', color: '#26a5e4' },
  gmb: { label: 'Google Business', short: 'GB', color: '#4285f4' },
  devto: { label: 'Dev.to', short: 'DEV', color: '#0a0a0a' },
  hashnode: { label: 'Hashnode', short: 'HN', color: '#2962ff' },
  medium: { label: 'Medium', short: 'Me', color: '#12100e' },
  wordpress: { label: 'WordPress', short: 'WP', color: '#21759b' },
  tumblr: { label: 'Tumblr', short: 't', color: '#35465c' },
  dribbble: { label: 'Dribbble', short: 'Dr', color: '#ea4c89' },
  lemmy: { label: 'Lemmy', short: 'Lm', color: '#00bc8c' },
};

export function getPlatformVisual(providerId: string): PlatformVisual {
  return (
    PLATFORM_VISUALS[providerId] ?? {
      label: providerId,
      short: providerId.slice(0, 2).toUpperCase(),
      color: '#612bd3',
    }
  );
}

export const STATE_META: Record<
  PostState,
  { label: string; badgeClass: string; dotClass: string }
> = {
  DRAFT: {
    label: 'Draft',
    badgeClass: 'bg-zinc-500/15 text-zinc-400 border-zinc-500/30',
    dotClass: 'bg-zinc-400',
  },
  PENDING_APPROVAL: {
    label: 'Pending Approval',
    badgeClass: 'bg-amber-500/15 text-amber-400 border-amber-500/30',
    dotClass: 'bg-amber-400',
  },
  CHANGES_REQUESTED: {
    label: 'Changes Requested',
    badgeClass: 'bg-orange-500/15 text-orange-400 border-orange-500/30',
    dotClass: 'bg-orange-400',
  },
  QUEUE: {
    label: 'Scheduled',
    badgeClass: 'bg-violet-500/15 text-violet-400 border-violet-500/30',
    dotClass: 'bg-violet-400',
  },
  PUBLISHING: {
    label: 'Publishing',
    badgeClass: 'bg-sky-500/15 text-sky-400 border-sky-500/30',
    dotClass: 'bg-sky-400 animate-pulse',
  },
  PUBLISHED: {
    label: 'Published',
    badgeClass: 'bg-emerald-500/15 text-emerald-400 border-emerald-500/30',
    dotClass: 'bg-emerald-400',
  },
  UNCONFIRMED: {
    label: 'Unconfirmed',
    badgeClass: 'bg-yellow-500/15 text-yellow-400 border-yellow-500/30',
    dotClass: 'bg-yellow-400',
  },
  ERROR: {
    label: 'Failed',
    badgeClass: 'bg-red-500/15 text-red-400 border-red-500/30',
    dotClass: 'bg-red-400',
  },
};

export function countTextUnits(text: string, asGraphemes: boolean): number {
  if (!text) return 0;
  if (asGraphemes && typeof Intl !== 'undefined' && 'Segmenter' in Intl) {
    const seg = new Intl.Segmenter(undefined, { granularity: 'grapheme' });
    let count = 0;
    for (const _ of seg.segment(text)) count++;
    return count;
  }
  return Array.from(text).length;
}

export function getCharLimit(caps: ProviderCapabilities | undefined, hasMedia: boolean): number {
  if (!caps) return 2000;
  return hasMedia ? caps.max_chars_with_media : caps.max_chars_text;
}

export function detectBrowserTimezone(): string {
  try {
    return Intl.DateTimeFormat().resolvedOptions().timeZone || 'UTC';
  } catch {
    return 'UTC';
  }
}

export const COMMON_TIMEZONES: string[] = [
  'UTC',
  'America/New_York',
  'America/Chicago',
  'America/Denver',
  'America/Los_Angeles',
  'America/Toronto',
  'America/Sao_Paulo',
  'Europe/London',
  'Europe/Paris',
  'Europe/Berlin',
  'Europe/Amsterdam',
  'Europe/Madrid',
  'Europe/Warsaw',
  'Asia/Dubai',
  'Asia/Kolkata',
  'Asia/Bangkok',
  'Asia/Singapore',
  'Asia/Kuala_Lumpur',
  'Asia/Shanghai',
  'Asia/Tokyo',
  'Asia/Seoul',
  'Australia/Sydney',
  'Pacific/Auckland',
];

export function formatShortDateTime(iso: string, timeZone?: string): string {
  try {
    const d = new Date(iso);
    return new Intl.DateTimeFormat(undefined, {
      month: 'short',
      day: 'numeric',
      hour: '2-digit',
      minute: '2-digit',
      timeZone: timeZone || undefined,
    }).format(d);
  } catch {
    return iso;
  }
}

export function formatTimeOnly(iso: string, timeZone?: string): string {
  try {
    const d = new Date(iso);
    return new Intl.DateTimeFormat(undefined, {
      hour: '2-digit',
      minute: '2-digit',
      timeZone: timeZone || undefined,
    }).format(d);
  } catch {
    return iso;
  }
}

export function toLocalDatetimeInput(iso?: string): string {
  const d = iso ? new Date(iso) : new Date(Date.now() + 3600 * 1000);
  if (Number.isNaN(d.getTime())) return '';
  const pad = (n: number) => String(n).padStart(2, '0');
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}T${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

export function formatMinutesAsHHMM(mins: number): string {
  const h = Math.floor(mins / 60) % 24;
  const m = mins % 60;
  return `${String(h).padStart(2, '0')}:${String(m).padStart(2, '0')}`;
}

export function parseHHMMToMinutes(hhmm: string): number {
  const [hStr, mStr] = hhmm.split(':');
  const h = Math.max(0, Math.min(23, Number(hStr) || 0));
  const m = Math.max(0, Math.min(59, Number(mStr) || 0));
  return h * 60 + m;
}

export function formatBytes(bytes: number): string {
  if (!bytes) return '0 B';
  const units = ['B', 'KB', 'MB', 'GB'];
  let idx = 0;
  let val = bytes;
  while (val >= 1024 && idx < units.length - 1) {
    val /= 1024;
    idx++;
  }
  return `${val.toFixed(idx === 0 ? 0 : 1)} ${units[idx]}`;
}

export function getMediaUrl(media: { url?: string; storage_key?: string }): string {
  if (media.url) return media.url;
  if (media.storage_key) return `/media/files/${encodeURIComponent(media.storage_key)}`;
  return '';
}

export function fileToBase64(file: File): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => {
      const result = String(reader.result || '');
      const comma = result.indexOf(',');
      resolve(comma >= 0 ? result.slice(comma + 1) : result);
    };
    reader.onerror = () => reject(new Error('Failed to read file'));
    reader.readAsDataURL(file);
  });
}

export const CHART_COLORS = [
  '#338ced',
  '#e76624',
  '#00a888',
  '#d28e05',
  '#e24d8b',
  '#0aac23',
];
