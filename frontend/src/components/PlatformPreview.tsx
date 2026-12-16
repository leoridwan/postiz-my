import {
  ArrowBigUp,
  Bookmark,
  Film,
  Globe,
  Heart,
  MessageCircle,
  MoreHorizontal,
  Play,
  Repeat2,
  Send,
  Share2,
  ThumbsUp,
} from 'lucide-react';
import { getMediaUrl, getPlatformVisual } from '../lib/platforms';
import type { Integration, MediaAsset } from '../types/api';
import { PlatformBadge } from './PlatformBadge';

export function PlatformPreview({
  providerId,
  integration,
  content,
  title,
  media,
  comments = [],
}: {
  providerId: string;
  integration?: Integration;
  content: string;
  title?: string;
  media: MediaAsset[];
  comments?: Array<{ content: string; delay_minutes?: number }>;
}) {
  const vis = getPlatformVisual(providerId);
  const name = integration?.custom_name || integration?.name || `${vis.label} Account`;
  const handle = integration?.profile_handle ? `@${integration.profile_handle}` : `@${providerId}_handle`;
  const text = content || 'Your post copy will preview live here...';
  const isEmpty = !content.trim();

  const renderMediaGrid = (aspect = 'aspect-video') => {
    if (media.length === 0) return null;
    return (
      <div
        className={`mt-2.5 grid gap-1 overflow-hidden rounded-xl border border-subtle bg-canvas ${
          media.length === 1 ? 'grid-cols-1' : 'grid-cols-2'
        }`}
      >
        {media.slice(0, 4).map((m) => (
          <div key={m.id} className={`relative flex items-center justify-center overflow-hidden bg-elevated ${aspect}`}>
            {m.media_type === 'image' ? (
              <img src={getMediaUrl(m)} alt={m.alt_text || m.original_name} className="h-full w-full object-cover" />
            ) : (
              <div className="flex flex-col items-center gap-1 text-muted">
                <Film className="h-7 w-7" />
                <span className="max-w-[90%] truncate text-[10px]">{m.original_name}</span>
              </div>
            )}
          </div>
        ))}
      </div>
    );
  };

  // X / Bluesky / Threads / Mastodon microblog layout
  if (['x', 'bluesky', 'threads', 'mastodon', 'mastodon-custom'].includes(providerId)) {
    return (
      <div className="rounded-2xl border border-subtle bg-panel p-4 shadow-sm">
        <div className="flex items-start gap-3">
          <div className="flex h-10 w-10 shrink-0 items-center justify-center rounded-full bg-brand text-sm font-bold text-white">
            {name.slice(0, 1).toUpperCase()}
          </div>
          <div className="min-w-0 flex-1">
            <div className="flex items-center justify-between gap-2">
              <div className="flex min-w-0 items-center gap-1.5">
                <span className="truncate text-sm font-bold text-fg">{name}</span>
                <span className="truncate text-xs text-muted">{handle} · now</span>
              </div>
              <PlatformBadge providerId={providerId} size="xs" />
            </div>
            <p className={`mt-1.5 whitespace-pre-wrap break-words text-sm leading-relaxed ${isEmpty ? 'italic text-muted' : 'text-fg'}`}>
              {text}
            </p>
            {renderMediaGrid('aspect-[16/10]')}
            <div className="mt-3 flex items-center justify-between text-xs text-muted">
              <span className="inline-flex items-center gap-1"><MessageCircle className="h-3.5 w-3.5" /> 12</span>
              <span className="inline-flex items-center gap-1"><Repeat2 className="h-3.5 w-3.5" /> 4</span>
              <span className="inline-flex items-center gap-1"><Heart className="h-3.5 w-3.5" /> 48</span>
              <span className="inline-flex items-center gap-1"><Share2 className="h-3.5 w-3.5" /></span>
            </div>
          </div>
        </div>
        {comments.length > 0 && (
          <div className="mt-3 space-y-2 border-t border-hairline pt-3">
            {comments.map((c, idx) => (
              <div key={idx} className="flex items-start gap-2.5 pl-4">
                <div className="mt-1 h-5 w-0.5 shrink-0 rounded-full bg-brand/50" />
                <div className="min-w-0 flex-1 rounded-lg bg-elevated p-2.5 text-xs">
                  <div className="mb-1 flex items-center justify-between text-[10px] text-muted">
                    <span className="font-semibold text-fg">Thread / Reply #{idx + 1}</span>
                    {c.delay_minutes ? <span>+{c.delay_minutes}m delay</span> : <span>Immediate</span>}
                  </div>
                  <p className="whitespace-pre-wrap text-fg">{c.content || '...'}</p>
                </div>
              </div>
            ))}
          </div>
        )}
      </div>
    );
  }

  // LinkedIn / Facebook professional feed layout
  if (['linkedin', 'linkedin-page', 'facebook'].includes(providerId)) {
    return (
      <div className="rounded-2xl border border-subtle bg-panel p-4 shadow-sm">
        <div className="flex items-center justify-between">
          <div className="flex items-center gap-2.5">
            <div className="flex h-10 w-10 items-center justify-center rounded-full bg-[#0a66c2] text-sm font-bold text-white">
              {name.slice(0, 1).toUpperCase()}
            </div>
            <div>
              <p className="text-sm font-bold text-fg">{name}</p>
              <p className="flex items-center gap-1 text-[11px] text-muted">
                Just now · <Globe className="h-3 w-3" />
              </p>
            </div>
          </div>
          <MoreHorizontal className="h-4 w-4 text-muted" />
        </div>
        <p className={`mt-3 whitespace-pre-wrap break-words text-sm leading-relaxed ${isEmpty ? 'italic text-muted' : 'text-fg'}`}>
          {text}
        </p>
        {renderMediaGrid('aspect-[4/3]')}
        <div className="mt-3 flex items-center justify-around border-t border-hairline pt-2.5 text-xs font-medium text-muted">
          <span className="inline-flex items-center gap-1.5"><ThumbsUp className="h-3.5 w-3.5" /> Like</span>
          <span className="inline-flex items-center gap-1.5"><MessageCircle className="h-3.5 w-3.5" /> Comment</span>
          <span className="inline-flex items-center gap-1.5"><Repeat2 className="h-3.5 w-3.5" /> Repost</span>
          <span className="inline-flex items-center gap-1.5"><Send className="h-3.5 w-3.5" /> Send</span>
        </div>
        {comments.length > 0 && (
          <div className="mt-2.5 rounded-xl bg-elevated p-2.5 text-xs">
            <p className="text-[10px] font-semibold text-brand-softText">Auto First Comment</p>
            <p className="mt-0.5 whitespace-pre-wrap text-fg">{comments[0].content || '...'}</p>
          </div>
        )}
      </div>
    );
  }

  // Instagram / Pinterest visual card
  if (['instagram', 'instagram-standalone', 'pinterest'].includes(providerId)) {
    return (
      <div className="overflow-hidden rounded-2xl border border-subtle bg-panel shadow-sm">
        <div className="flex items-center justify-between px-3.5 py-2.5">
          <div className="flex items-center gap-2">
            <div className="flex h-8 w-8 items-center justify-center rounded-full bg-gradient-to-tr from-amber-500 via-pink-500 to-purple-600 text-xs font-bold text-white">
              {name.slice(0, 1).toUpperCase()}
            </div>
            <span className="text-xs font-bold text-fg">{handle.replace(/^@/, '')}</span>
          </div>
          <MoreHorizontal className="h-4 w-4 text-muted" />
        </div>
        <div className="flex aspect-square items-center justify-center bg-elevated">
          {media[0] && media[0].media_type === 'image' ? (
            <img src={getMediaUrl(media[0])} alt={media[0].alt_text || ''} className="h-full w-full object-cover" />
          ) : media[0] ? (
            <div className="flex flex-col items-center gap-1 text-muted">
              <Play className="h-10 w-10" />
              <span className="text-xs">{media[0].original_name}</span>
            </div>
          ) : (
            <span className="text-xs text-muted">Attach an image or video for {vis.label}</span>
          )}
        </div>
        <div className="p-3.5">
          <div className="mb-2 flex items-center justify-between text-fg">
            <div className="flex items-center gap-3">
              <Heart className="h-4 w-4" />
              <MessageCircle className="h-4 w-4" />
              <Send className="h-4 w-4" />
            </div>
            <Bookmark className="h-4 w-4" />
          </div>
          {title && <p className="mb-1 text-xs font-bold text-fg">{title}</p>}
          <p className={`whitespace-pre-wrap break-words text-xs ${isEmpty ? 'italic text-muted' : 'text-fg'}`}>
            <strong className="mr-1.5">{handle.replace(/^@/, '')}</strong>
            {text}
          </p>
        </div>
      </div>
    );
  }

  // TikTok / YouTube vertical/video mockup
  if (['tiktok', 'youtube'].includes(providerId)) {
    return (
      <div className="overflow-hidden rounded-2xl border border-subtle bg-panel shadow-sm">
        <div className="relative flex aspect-video items-center justify-center bg-black text-white">
          {media[0] && media[0].media_type === 'image' ? (
            <img src={getMediaUrl(media[0])} alt="" className="h-full w-full object-cover opacity-80" />
          ) : (
            <div className="flex flex-col items-center gap-2">
              <div className="flex h-12 w-12 items-center justify-center rounded-full bg-white/20 backdrop-blur">
                <Play className="h-6 w-6 fill-white text-white" />
              </div>
              <span className="text-xs text-zinc-300">
                {media[0] ? media[0].original_name : `Attach video for ${vis.label}`}
              </span>
            </div>
          )}
          <span className="absolute right-2.5 top-2.5">
            <PlatformBadge providerId={providerId} size="xs" />
          </span>
        </div>
        <div className="p-3.5">
          {title && <h4 className="text-sm font-bold text-fg">{title}</h4>}
          <p className="mt-0.5 text-xs text-muted">{name}</p>
          <p className={`mt-2 whitespace-pre-wrap break-words text-xs ${isEmpty ? 'italic text-muted' : 'text-fg'}`}>
            {text}
          </p>
        </div>
      </div>
    );
  }

  // Reddit
  if (providerId === 'reddit') {
    return (
      <div className="rounded-2xl border border-subtle bg-panel p-4 shadow-sm">
        <div className="flex items-center gap-2 text-[11px] text-muted">
          <PlatformBadge providerId="reddit" size="xs" />
          <span className="font-semibold text-fg">r/community</span>
          <span>· Posted by u/{handle.replace(/^@/, '')}</span>
        </div>
        <h4 className="mt-1.5 text-base font-bold text-fg">{title || 'Post Title'}</h4>
        <p className={`mt-1.5 whitespace-pre-wrap break-words text-xs leading-relaxed ${isEmpty ? 'italic text-muted' : 'text-fg'}`}>
          {text}
        </p>
        {renderMediaGrid('aspect-video')}
        <div className="mt-3 flex items-center gap-4 text-xs text-muted">
          <span className="inline-flex items-center gap-1"><ArrowBigUp className="h-4 w-4" /> 142</span>
          <span className="inline-flex items-center gap-1"><MessageCircle className="h-3.5 w-3.5" /> 18 Comments</span>
          <span className="inline-flex items-center gap-1"><Share2 className="h-3.5 w-3.5" /> Share</span>
        </div>
      </div>
    );
  }

  // Discord / Telegram / Slack chat bubble
  if (['discord', 'telegram', 'slack'].includes(providerId)) {
    return (
      <div className="rounded-2xl border border-subtle bg-panel p-4 shadow-sm">
        <div className="flex items-start gap-2.5">
          <PlatformBadge providerId={providerId} size="md" />
          <div className="min-w-0 flex-1">
            <div className="flex items-center gap-2">
              <span className="text-xs font-bold text-fg">{name}</span>
              <span className="rounded bg-brand-soft px-1.5 py-0.5 text-[9px] font-bold text-brand-softText">BOT</span>
              <span className="text-[10px] text-muted">Today</span>
            </div>
            <div className="mt-1.5 rounded-xl rounded-tl-sm border border-subtle bg-elevated p-3">
              <p className={`whitespace-pre-wrap break-words text-xs leading-relaxed ${isEmpty ? 'italic text-muted' : 'text-fg'}`}>
                {text}
              </p>
              {renderMediaGrid('aspect-video')}
            </div>
          </div>
        </div>
      </div>
    );
  }

  // Generic / Blog fallback (WordPress, Dev.to, Hashnode, Medium, GMB, Tumblr, Dribbble, Lemmy)
  return (
    <div className="rounded-2xl border border-subtle bg-panel p-4 shadow-sm">
      <div className="mb-2 flex items-center justify-between">
        <PlatformBadge providerId={providerId} size="sm" showLabel />
        <span className="text-[11px] text-muted">{name}</span>
      </div>
      {title && <h4 className="mb-1.5 text-base font-bold text-fg">{title}</h4>}
      <p className={`whitespace-pre-wrap break-words text-xs leading-relaxed ${isEmpty ? 'italic text-muted' : 'text-fg'}`}>
        {text}
      </p>
      {renderMediaGrid('aspect-video')}
    </div>
  );
}
