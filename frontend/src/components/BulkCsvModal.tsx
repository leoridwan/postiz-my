import React, { useState } from 'react';
import { AlertCircle, CheckCircle2, FileSpreadsheet, Loader2, Upload, X } from 'lucide-react';
import { useAuth } from '../context/AuthContext';
import { useToast } from '../context/ToastContext';
import { api } from '../lib/api';
import { detectBrowserTimezone } from '../lib/platforms';
import type { CsvPreviewResponse, Integration } from '../types/api';

const SAMPLE_CSV = `publish_at,content,title
2026-06-01T14:00:00Z,"Launching our open-source Rust scheduler today! Fast, secure, and single-binary.",Launch Announcement
2026-06-02T15:30:00Z,"Pro tip: use First Comments to keep external links out of your main caption.",Scheduling Tip`;

export function BulkCsvModal({
  open,
  integrations,
  onClose,
  onImported,
}: {
  open: boolean;
  integrations: Integration[];
  onClose: () => void;
  onImported: () => void;
}) {
  const { user } = useAuth();
  const { toast } = useToast();
  const [csvText, setCsvText] = useState(SAMPLE_CSV);
  const [selectedIds, setSelectedIds] = useState<string[]>([]);
  const [targetState, setTargetState] = useState<'QUEUE' | 'DRAFT' | 'PENDING_APPROVAL'>('QUEUE');
  const [preview, setPreview] = useState<CsvPreviewResponse | null>(null);
  const [busy, setBusy] = useState(false);

  if (!open) return null;

  const timezone = user?.timezone_name || detectBrowserTimezone();

  const toggleChannel = (id: string) => {
    setSelectedIds((prev) => (prev.includes(id) ? prev.filter((x) => x !== id) : [...prev, id]));
  };

  const handleFileUpload = async (e: React.ChangeEvent<HTMLInputElement>) => {
    const file = e.target.files?.[0];
    if (!file) return;
    const text = await file.text();
    setCsvText(text);
    setPreview(null);
  };

  const handlePreview = async () => {
    if (!csvText.trim()) return;
    setBusy(true);
    try {
      const res = await api.previewBulkCsv({
        csv_text: csvText,
        timezone_name: timezone,
        default_integration_ids: selectedIds.length > 0 ? selectedIds : undefined,
      });
      setPreview(res);
    } catch (err) {
      toast(err instanceof Error ? err.message : 'Preview failed', 'error');
    } finally {
      setBusy(false);
    }
  };

  const handleImport = async () => {
    setBusy(true);
    try {
      const res = await api.importBulkCsv({
        csv_text: csvText,
        timezone_name: timezone,
        default_integration_ids: selectedIds.length > 0 ? selectedIds : undefined,
        target_state: targetState,
      });
      toast(`Imported ${res.created_count} posts (${res.skipped_count} skipped)`, 'success');
      onImported();
      onClose();
    } catch (err) {
      toast(err instanceof Error ? err.message : 'Bulk CSV import failed', 'error');
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/65 p-4 backdrop-blur-sm">
      <div className="flex max-h-[90vh] w-full max-w-3xl flex-col overflow-hidden rounded-modal border border-subtle bg-panel shadow-2xl">
        <div className="flex items-center justify-between border-b border-hairline px-5 py-4">
          <div className="flex items-center gap-2.5">
            <FileSpreadsheet className="h-5 w-5 text-brand" />
            <div>
              <h2 className="text-base font-bold text-fg">Bulk CSV Import</h2>
              <p className="text-xs text-muted">
                Columns: <code>publish_at, content, title, integration_ids</code> · Timezone: {timezone}
              </p>
            </div>
          </div>
          <button type="button" onClick={onClose} className="rounded-lg p-1.5 text-muted hover:bg-hover hover:text-fg">
            <X className="h-5 w-5" />
          </button>
        </div>

        <div className="min-h-0 flex-1 space-y-4 overflow-y-auto p-5">
          {/* Default Channels */}
          <div>
            <p className="mb-1.5 text-xs font-semibold text-muted">Default Target Channels (for rows without integration_ids)</p>
            <div className="flex flex-wrap gap-1.5">
              {integrations.map((ch) => {
                const active = selectedIds.includes(ch.id);
                return (
                  <button
                    key={ch.id}
                    type="button"
                    onClick={() => toggleChannel(ch.id)}
                    className={`rounded-lg border px-2.5 py-1 text-xs font-medium transition ${
                      active
                        ? 'border-brand bg-brand-soft text-brand-softText'
                        : 'border-subtle bg-elevated text-muted hover:text-fg'
                    }`}
                  >
                    {ch.custom_name || ch.name}
                  </button>
                );
              })}
              {integrations.length === 0 && (
                <span className="text-xs text-amber-400">Connect at least one channel first.</span>
              )}
            </div>
          </div>

          <div className="flex flex-wrap items-center justify-between gap-2">
            <label className="btn-secondary cursor-pointer text-xs">
              <Upload className="h-3.5 w-3.5" /> Upload .csv File
              <input type="file" accept=".csv,text/csv" className="hidden" onChange={handleFileUpload} />
            </label>
            <div className="flex items-center gap-2 text-xs">
              <span className="text-muted">Import as:</span>
              <select
                className="input w-44 py-1.5 text-xs"
                value={targetState}
                onChange={(e) => setTargetState(e.target.value as 'QUEUE' | 'DRAFT' | 'PENDING_APPROVAL')}
              >
                <option value="QUEUE">Scheduled (QUEUE)</option>
                <option value="DRAFT">Draft</option>
                <option value="PENDING_APPROVAL">Pending Approval</option>
              </select>
            </div>
          </div>

          <textarea
            rows={7}
            className="input font-mono text-xs"
            value={csvText}
            onChange={(e) => {
              setCsvText(e.target.value);
              setPreview(null);
            }}
            placeholder="publish_at,content,title"
          />

          {/* Dry-Run Preview Table */}
          {preview && (
            <div className="rounded-xl border border-subtle bg-elevated p-3.5">
              <div className="mb-2.5 flex flex-wrap items-center gap-3 text-xs">
                <span className="font-bold text-fg">Dry-Run Validation:</span>
                <span className="text-emerald-400">{preview.valid_rows} valid</span>
                <span className={preview.invalid_rows > 0 ? 'text-red-400' : 'text-muted'}>
                  {preview.invalid_rows} invalid
                </span>
                <span className="text-muted">{preview.total_rows} total rows</span>
              </div>
              <div className="max-h-52 overflow-auto rounded-lg border border-hairline">
                <table className="w-full text-left text-xs">
                  <thead className="bg-panel text-[11px] text-muted">
                    <tr>
                      <th className="px-2.5 py-2">#</th>
                      <th className="px-2.5 py-2">Status</th>
                      <th className="px-2.5 py-2">Publish At</th>
                      <th className="px-2.5 py-2">Content / Errors</th>
                    </tr>
                  </thead>
                  <tbody className="divide-y divide-hairline">
                    {preview.rows.map((r) => (
                      <tr key={r.row_no} className="bg-elevated/60">
                        <td className="px-2.5 py-2 text-muted">{r.row_no}</td>
                        <td className="px-2.5 py-2">
                          {r.valid ? (
                            <CheckCircle2 className="h-4 w-4 text-emerald-400" />
                          ) : (
                            <AlertCircle className="h-4 w-4 text-red-400" />
                          )}
                        </td>
                        <td className="whitespace-nowrap px-2.5 py-2 text-muted">{r.publish_at || '—'}</td>
                        <td className="px-2.5 py-2">
                          <p className="line-clamp-1 text-fg">{r.content || '—'}</p>
                          {r.errors && r.errors.length > 0 && (
                            <p className="mt-0.5 text-[11px] text-red-400">{r.errors.join('; ')}</p>
                          )}
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            </div>
          )}
        </div>

        <div className="flex items-center justify-end gap-2 border-t border-hairline px-5 py-3.5">
          <button type="button" onClick={onClose} className="btn-ghost">
            Cancel
          </button>
          <button type="button" disabled={busy} onClick={() => void handlePreview()} className="btn-secondary">
            {busy ? <Loader2 className="h-4 w-4 animate-spin" /> : null} Validate / Preview
          </button>
          <button
            type="button"
            disabled={busy || (preview !== null && preview.valid_rows === 0)}
            onClick={() => void handleImport()}
            className="btn-primary"
          >
            {busy ? <Loader2 className="h-4 w-4 animate-spin" /> : null}
            Import {preview ? `${preview.valid_rows} Posts` : 'CSV'}
          </button>
        </div>
      </div>
    </div>
  );
}
