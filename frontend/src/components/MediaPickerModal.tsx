import React, { useEffect, useState } from 'react';
import { Check, Film, FileText, Loader2, Search, Upload, X } from 'lucide-react';
import { useToast } from '../context/ToastContext';
import { api } from '../lib/api';
import { fileToBase64, formatBytes, getMediaUrl } from '../lib/platforms';
import type { MediaAsset, MediaFolder } from '../types/api';

export function MediaPickerModal({
  open,
  selectedIds,
  onClose,
  onConfirm,
}: {
  open: boolean;
  selectedIds: string[];
  onClose: () => void;
  onConfirm: (assets: MediaAsset[]) => void;
}) {
  const { toast } = useToast();
  const [items, setItems] = useState<MediaAsset[]>([]);
  const [folders, setFolders] = useState<MediaFolder[]>([]);
  const [folderId, setFolderId] = useState<string>('');
  const [search, setSearch] = useState('');
  const [picked, setPicked] = useState<string[]>([]);
  const [loading, setLoading] = useState(false);
  const [uploading, setUploading] = useState(false);

  const load = async () => {
    setLoading(true);
    try {
      const res = await api.listMedia({
        folder_id: folderId || undefined,
        search: search.trim() || undefined,
        limit: 60,
      });
      setItems(Array.isArray(res.items) ? res.items : []);
      setFolders(Array.isArray(res.folders) ? res.folders : []);
    } catch (e) {
      toast(e instanceof Error ? e.message : 'Failed to load media', 'error');
    } finally {
      setLoading(false);
    }
  };

  useEffect(() => {
    if (!open) return;
    setPicked(selectedIds);
    void load();
  }, [open, folderId]);

  if (!open) return null;

  const toggle = (id: string) => {
    setPicked((prev) => (prev.includes(id) ? prev.filter((x) => x !== id) : [...prev, id]));
  };

  const handleUpload = async (e: React.ChangeEvent<HTMLInputElement>) => {
    const files = e.target.files;
    if (!files || files.length === 0) return;
    setUploading(true);
    try {
      const uploaded: MediaAsset[] = [];
      for (const file of Array.from(files)) {
        const b64 = await fileToBase64(file);
        const res = await api.uploadMediaBase64({
          filename: file.name,
          mime_type: file.type || 'application/octet-stream',
          data_base64: b64,
          folder_id: folderId || null,
        });
        uploaded.push(res.media);
      }
      setItems((prev) => [...uploaded, ...prev]);
      setPicked((prev) => [...prev, ...uploaded.map((u) => u.id)]);
      toast(`Uploaded ${uploaded.length} file(s) & auto-selected`, 'success');
    } catch (err) {
      toast(err instanceof Error ? err.message : 'Upload failed', 'error');
    } finally {
      setUploading(false);
      e.target.value = '';
    }
  };

  return (
    <div className="fixed inset-0 z-[60] flex items-center justify-center bg-black/70 p-4 backdrop-blur-sm">
      <div className="flex max-h-[85vh] w-full max-w-4xl flex-col overflow-hidden rounded-modal border border-subtle bg-panel shadow-2xl">
        <div className="flex items-center justify-between border-b border-hairline px-5 py-3.5">
          <h2 className="text-base font-bold text-fg">Attach Media</h2>
          <button type="button" onClick={onClose} className="rounded-lg p-1.5 text-muted hover:bg-hover hover:text-fg">
            <X className="h-5 w-5" />
          </button>
        </div>

        <div className="flex flex-wrap items-center gap-2 border-b border-hairline px-5 py-3">
          <div className="relative flex-1 min-w-[180px]">
            <Search className="pointer-events-none absolute left-3 top-1/2 h-4 w-4 -translate-y-1/2 text-muted" />
            <input
              className="input pl-9 text-xs"
              placeholder="Search media..."
              value={search}
              onChange={(e) => setSearch(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === 'Enter') void load();
              }}
            />
          </div>
          <select
            className="input w-40 text-xs"
            value={folderId}
            onChange={(e) => setFolderId(e.target.value)}
          >
            <option value="">All Folders</option>
            {folders.map((f) => (
              <option key={f.id} value={f.id}>
                {f.name}
              </option>
            ))}
          </select>
          <label className="btn-secondary cursor-pointer text-xs">
            {uploading ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Upload className="h-3.5 w-3.5" />}
            Upload Files
            <input type="file" multiple accept="image/*,video/*,.pdf" className="hidden" onChange={handleUpload} />
          </label>
        </div>

        <div className="min-h-0 flex-1 overflow-y-auto p-5">
          {loading ? (
            <div className="flex items-center justify-center py-12 text-muted">
              <Loader2 className="mr-2 h-5 w-5 animate-spin" /> Loading media...
            </div>
          ) : items.length === 0 ? (
            <div className="py-14 text-center text-sm text-muted">No media found. Upload files above!</div>
          ) : (
            <div className="grid grid-cols-2 gap-3 sm:grid-cols-3 md:grid-cols-4">
              {items.map((item) => {
                const isSelected = picked.includes(item.id);
                const url = getMediaUrl(item);
                return (
                  <button
                    key={item.id}
                    type="button"
                    onClick={() => toggle(item.id)}
                    className={`group relative overflow-hidden rounded-xl border text-left transition ${
                      isSelected ? 'border-brand ring-2 ring-brand/40' : 'border-subtle hover:border-brand/50'
                    }`}
                  >
                    <div className="flex aspect-square items-center justify-center overflow-hidden bg-elevated">
                      {item.media_type === 'image' ? (
                        <img src={url} alt={item.alt_text || item.original_name} className="h-full w-full object-cover" />
                      ) : item.media_type === 'video' ? (
                        <Film className="h-8 w-8 text-muted" />
                      ) : (
                        <FileText className="h-8 w-8 text-muted" />
                      )}
                    </div>
                    <div className="p-2">
                      <p className="truncate text-xs font-medium text-fg">{item.original_name}</p>
                      <p className="text-[10px] text-muted">{formatBytes(item.file_size)}</p>
                    </div>
                    {isSelected && (
                      <span className="absolute right-2 top-2 flex h-6 w-6 items-center justify-center rounded-full bg-brand text-white shadow">
                        <Check className="h-3.5 w-3.5" />
                      </span>
                    )}
                  </button>
                );
              })}
            </div>
          )}
        </div>

        <div className="flex items-center justify-between border-t border-hairline px-5 py-3.5">
          <span className="text-xs text-muted">{picked.length} selected</span>
          <div className="flex gap-2">
            <button type="button" onClick={onClose} className="btn-ghost text-xs">
              Cancel
            </button>
            <button
              type="button"
              onClick={() => {
                const chosen = items.filter((i) => picked.includes(i.id));
                onConfirm(chosen);
                onClose();
              }}
              className="btn-primary text-xs"
            >
              Attach Selected ({picked.length})
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}
