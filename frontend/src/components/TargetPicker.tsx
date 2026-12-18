import React, { useEffect, useState } from 'react';
import { CheckCircle2, Loader2 } from 'lucide-react';

export type PickableTarget = {
  id: string;
  name: string;
  username?: string | null;
  picture_url?: string | null;
  metadata?: Record<string, unknown>;
};

/**
 * Multi-select picker for two-step connects: every ticked Facebook Page /
 * YouTube channel is saved as its own channel in this profile. Channels
 * connected earlier are never replaced — reconnecting one only refreshes it.
 */
export function TargetPicker({
  targets,
  busy,
  onConnect,
}: {
  targets: PickableTarget[];
  busy: boolean;
  onConnect: (targetIds: string[]) => void;
}) {
  const [checked, setChecked] = useState<string[]>([]);

  useEffect(() => {
    // One obvious target: pre-tick it. Several: let the owner choose, so
    // unrelated Pages are never connected by accident.
    setChecked(targets.length === 1 ? [targets[0].id] : []);
  }, [targets]);

  const toggle = (id: string) =>
    setChecked((prev) => (prev.includes(id) ? prev.filter((x) => x !== id) : [...prev, id]));

  return (
    <div className="space-y-2">
      <p className="text-xs text-muted">
        Tick every Page/channel you want in this profile — each one is saved as its own channel.
        Channels you connected before stay connected. To add a channel from another account later,
        use Add Channel again and pick that account.
      </p>
      {targets.map((t) => (
        <label
          key={t.id}
          className="flex w-full cursor-pointer items-center justify-between rounded-xl border border-subtle bg-elevated p-3 text-left transition hover:border-brand hover:bg-hover"
        >
          <span className="flex items-center gap-3">
            <input
              type="checkbox"
              className="h-4 w-4 shrink-0"
              checked={checked.includes(t.id)}
              disabled={busy}
              onChange={() => toggle(t.id)}
            />
            {t.picture_url ? (
              <img src={t.picture_url} alt="" className="h-8 w-8 rounded-full object-cover" />
            ) : null}
            <span>
              <span className="block text-sm font-semibold text-fg">{t.name}</span>
              {t.username && <span className="block text-xs text-muted">@{t.username.replace(/^@/, '')}</span>}
            </span>
          </span>
          {checked.includes(t.id) && <CheckCircle2 className="h-4 w-4 shrink-0 text-brand" />}
        </label>
      ))}
      <button
        type="button"
        disabled={busy || checked.length === 0}
        onClick={() => onConnect(checked)}
        className="btn-primary w-full py-2.5 disabled:opacity-50"
      >
        {busy ? <Loader2 className="h-4 w-4 animate-spin" /> : <CheckCircle2 className="h-4 w-4" />}
        Connect {checked.length > 0 ? `${checked.length} selected` : 'selected'}
      </button>
    </div>
  );
}
