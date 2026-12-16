import React, { useEffect, useState } from 'react';
import { Clock, Plus, RefreshCw, Save, Trash2, X } from 'lucide-react';
import { useToast } from '../context/ToastContext';
import { api } from '../lib/api';
import { formatMinutesAsHHMM, parseHHMMToMinutes } from '../lib/platforms';
import type { Customer, Integration } from '../types/api';
import { PlatformBadge } from './PlatformBadge';

export function ChannelSettingsModal({
  integration,
  customers,
  onClose,
  onUpdated,
  onDeleted,
}: {
  integration: Integration | null;
  customers: Customer[];
  onClose: () => void;
  onUpdated: (updated: Integration) => void;
  onDeleted: (id: string) => void;
}) {
  const { toast } = useToast();
  const [customName, setCustomName] = useState('');
  const [customerId, setCustomerId] = useState<string>('');
  const [disabled, setDisabled] = useState(false);
  const [slots, setSlots] = useState<number[]>([480, 720, 1080]);
  const [newTime, setNewTime] = useState('09:00');
  const [saving, setSaving] = useState(false);
  const [refreshing, setRefreshing] = useState(false);

  useEffect(() => {
    if (!integration) return;
    setCustomName(integration.custom_name || '');
    setCustomerId(integration.customer_id || '');
    setDisabled(Boolean(integration.disabled));
    setSlots(
      Array.isArray(integration.posting_times) && integration.posting_times.length > 0
        ? integration.posting_times.map((t) => t.time)
        : [480, 720, 1080]
    );
  }, [integration]);

  if (!integration) return null;

  const handleSave = async (e: React.FormEvent) => {
    e.preventDefault();
    setSaving(true);
    try {
      const res = await api.updateIntegration(integration.id, {
        custom_name: customName.trim() || null,
        customer_id: customerId || null,
        disabled,
        posting_times: slots.sort((a, b) => a - b).map((time) => ({ time })),
      });
      toast('Channel settings saved', 'success');
      onUpdated(res.integration);
      onClose();
    } catch (err) {
      toast(err instanceof Error ? err.message : 'Failed to save channel settings', 'error');
    } finally {
      setSaving(false);
    }
  };

  const handleRefresh = async () => {
    setRefreshing(true);
    try {
      const res = await api.refreshIntegration(integration.id);
      toast('Token refreshed successfully', 'success');
      onUpdated(res.integration);
    } catch (err) {
      toast(err instanceof Error ? err.message : 'Token refresh failed', 'error');
    } finally {
      setRefreshing(false);
    }
  };

  const handleDelete = async () => {
    if (!window.confirm(`Disconnect "${integration.custom_name || integration.name}"? Scheduled posts on this channel will be removed.`)) {
      return;
    }
    try {
      await api.deleteIntegration(integration.id);
      toast('Channel disconnected', 'success');
      onDeleted(integration.id);
      onClose();
    } catch (err) {
      toast(err instanceof Error ? err.message : 'Failed to disconnect channel', 'error');
    }
  };

  const addSlot = () => {
    const mins = parseHHMMToMinutes(newTime);
    if (!slots.includes(mins)) {
      setSlots((prev) => [...prev, mins].sort((a, b) => a - b));
    }
  };

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/65 p-4 backdrop-blur-sm">
      <form
        onSubmit={handleSave}
        className="w-full max-w-lg rounded-modal border border-subtle bg-panel p-6 shadow-2xl"
      >
        <div className="mb-4 flex items-center justify-between">
          <div className="flex items-center gap-2.5">
            <PlatformBadge providerId={integration.provider_id} size="md" />
            <div>
              <h2 className="text-base font-bold text-fg">{integration.custom_name || integration.name}</h2>
              <p className="text-xs text-muted">
                {integration.profile_handle ? `@${integration.profile_handle}` : integration.provider_id}
              </p>
            </div>
          </div>
          <button
            type="button"
            onClick={onClose}
            className="rounded-lg p-1.5 text-muted hover:bg-hover hover:text-fg"
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        {integration.last_error && (
          <div className="mb-4 rounded-xl border border-red-500/30 bg-red-500/10 p-3 text-xs text-red-300">
            <strong>Last health error:</strong> {integration.last_error}
          </div>
        )}

        <div className="space-y-4">
          <div>
            <label className="mb-1 block text-xs font-semibold text-muted">Custom Display Name</label>
            <input
              className="input"
              placeholder={integration.name}
              value={customName}
              onChange={(e) => setCustomName(e.target.value)}
            />
          </div>

          <div>
            <label className="mb-1 block text-xs font-semibold text-muted">Client / Brand Folder</label>
            <select className="input" value={customerId} onChange={(e) => setCustomerId(e.target.value)}>
              <option value="">Unassigned (General)</option>
              {customers.map((c) => (
                <option key={c.id} value={c.id}>
                  {c.name}
                </option>
              ))}
            </select>
          </div>

          {/* Posting Time Slots */}
          <div>
            <label className="mb-1.5 flex items-center gap-1.5 text-xs font-semibold text-muted">
              <Clock className="h-3.5 w-3.5" /> Daily Posting Time Slots (used by "Find Next Slot")
            </label>
            <div className="mb-2 flex flex-wrap gap-1.5">
              {slots.map((m) => (
                <span
                  key={m}
                  className="inline-flex items-center gap-1.5 rounded-lg border border-subtle bg-elevated px-2.5 py-1 text-xs font-semibold text-fg"
                >
                  {formatMinutesAsHHMM(m)}
                  <button
                    type="button"
                    onClick={() => setSlots((prev) => prev.filter((x) => x !== m))}
                    className="text-muted hover:text-red-400"
                  >
                    <X className="h-3 w-3" />
                  </button>
                </span>
              ))}
            </div>
            <div className="flex gap-2">
              <input
                type="time"
                className="input w-36"
                value={newTime}
                onChange={(e) => setNewTime(e.target.value)}
              />
              <button type="button" onClick={addSlot} className="btn-secondary">
                <Plus className="h-3.5 w-3.5" /> Add Slot
              </button>
            </div>
          </div>

          <label className="flex cursor-pointer items-center justify-between rounded-xl border border-subtle bg-elevated px-3.5 py-2.5">
            <div>
              <p className="text-xs font-semibold text-fg">Pause / Disable Channel</p>
              <p className="text-[11px] text-muted">Temporarily prevent scheduled posts from publishing here</p>
            </div>
            <input
              type="checkbox"
              checked={disabled}
              onChange={(e) => setDisabled(e.target.checked)}
              className="h-4 w-4 accent-brand"
            />
          </label>
        </div>

        <div className="mt-6 flex flex-wrap items-center justify-between gap-2 border-t border-hairline pt-4">
          <div className="flex items-center gap-2">
            <button
              type="button"
              disabled={refreshing}
              onClick={() => void handleRefresh()}
              className="btn-secondary text-xs"
            >
              <RefreshCw className={`h-3.5 w-3.5 ${refreshing ? 'animate-spin' : ''}`} /> Refresh Token
            </button>
            <button type="button" onClick={() => void handleDelete()} className="btn-danger text-xs">
              <Trash2 className="h-3.5 w-3.5" /> Delete
            </button>
          </div>
          <div className="flex items-center gap-2">
            <button type="button" onClick={onClose} className="btn-ghost text-xs">
              Cancel
            </button>
            <button type="submit" disabled={saving} className="btn-primary text-xs">
              <Save className="h-3.5 w-3.5" /> {saving ? 'Saving...' : 'Save Changes'}
            </button>
          </div>
        </div>
      </form>
    </div>
  );
}
