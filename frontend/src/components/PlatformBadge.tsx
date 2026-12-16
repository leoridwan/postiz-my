import { getPlatformVisual } from '../lib/platforms';

export function PlatformBadge({
  providerId,
  size = 'sm',
  showLabel = false,
}: {
  providerId: string;
  size?: 'xs' | 'sm' | 'md';
  showLabel?: boolean;
}) {
  const vis = getPlatformVisual(providerId);
  const dims =
    size === 'xs'
      ? 'h-4 w-4 text-[9px]'
      : size === 'md'
        ? 'h-8 w-8 text-xs'
        : 'h-6 w-6 text-[10px]';

  return (
    <span className="inline-flex items-center gap-1.5">
      <span
        className={`inline-flex shrink-0 items-center justify-center rounded-md font-bold text-white shadow-sm ring-1 ring-white/10 ${dims}`}
        style={{ backgroundColor: vis.color }}
        title={vis.label}
      >
        {vis.short}
      </span>
      {showLabel && <span className="text-xs font-medium text-fg">{vis.label}</span>}
    </span>
  );
}
