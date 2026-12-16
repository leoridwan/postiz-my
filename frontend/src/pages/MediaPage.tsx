import React, { useCallback, useEffect, useState } from 'react';
import {
  CheckSquare,
  Edit3,
  FileText,
  Film,
  Folder,
  FolderInput,
  FolderPlus,
  Globe,
  Image as ImageIcon,
  Loader2,
  Search,
  Square,
  Trash2,
  Upload,
  X,
} from 'lucide-react';
import { useAuth } from '../context/AuthContext';
import { useToast } from '../context/ToastContext';
import { api } from '../lib/api';
import { fileToBase64, formatBytes, formatShortDateTime, getMediaUrl } from '../lib/platforms';
import type { MediaAsset, MediaFolder } from '../types/api';

export function MediaPage() {
  const { org } = useAuth();
  const { toast } = useToast();

  const [items, setItems] = useState<MediaAsset[]>([]);
  const [folders, setFolders] = useState<MediaFolder[]>([]);
  const [total, setTotal] = useState(0);
  const [activeFolder, setActiveFolder] = useState<string>('');
  const [mediaType, setMediaType] = useState<string>('all');
  const [search, setSearch] = useState('');
  const [loading, setLoading] = useState(true);
  const [uploading, setUploading] = useState(false);
  const [draggingOver, setDraggingOver] = useState(false);

  const [selectedIds, setSelectedIds] = useState<string[]>([]);
  const [moveTarget, setMoveTarget] = useState<string>('');

  // Modals
  const [newFolderName, setNewFolderName] = useState('');
  const [urlModalOpen, setUrlModalOpen] = useState(false);
  const [importUrl, setImportUrl] = useState('');
  const [importAlt, setImportAlt] = useState('');
  const [editing, setEditing] = useState<MediaAsset | null>(null);
  const [editAlt, setEditAlt] = useState('');
  const [editTags, setEditTags] = useState('');
  const [editFolder, setEditFolder] = useState('');

  const load = useCallback(async () => {
    setLoading(true);
    try {
      const res = await api.listMedia({
        folder_id: activeFolder || undefined,
        media_type: mediaType !== 'all' ? mediaType : undefined,
        search: search.trim() || undefined,
        limit: 80,
      });
      setItems(Array.isArray(res.items) ? res.items : []);
      setFolders(Array.isArray(res.folders) ? res.folders : []);
      setTotal(res.total ?? 0);
    } catch (e) {
      toast(e instanceof Error ? e.message : 'Failed to load media library', 'error');
    } finally {
      setLoading(false);
    }
  }, [activeFolder, mediaType, search, toast]);

  useEffect(() => {
    void load();
  }, [load, org?.id]);

  const uploadFiles = async (fileList: FileList | File[]) => {
    const files = Array.from(fileList);
    if (files.length === 0) return;
    setUploading(true);
    try {
      for (const f of files) {
        const b64 = await fileToBase64(f);
        await api.uploadMediaBase64({
          filename: f.name,
          mime_type: f.type || 'application/octet-stream',
          data_base64: b64,
          folder_id: activeFolder || null,
        });
      }
      toast(`Uploaded ${files.length} asset(s)`, 'success');
      await load();
    } catch (e) {
      toast(e instanceof Error ? e.message : 'Upload failed', 'error');
    } finally {
      setUploading(false);
    }
  };

  const handleImportUrl = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!importUrl.trim()) return;
    setUploading(true);
    try {
      await api.importMediaFromUrl({
        url: importUrl.trim(),
        folder_id: activeFolder || null,
        alt_text: importAlt.trim() || undefined,
      });
      toast('Media imported from URL', 'success');
      setImportUrl('');
      setImportAlt('');
      setUrlModalOpen(false);
      await load();
    } catch (err) {
      toast(err instanceof Error ? err.message : 'URL import failed', 'error');
    } finally {
      setUploading(false);
    }
  };

  const handleCreateFolder = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!newFolderName.trim()) return;
    try {
      const res = await api.createMediaFolder({ name: newFolderName.trim() });
      setFolders((prev) => [...prev, res.folder]);
      setNewFolderName('');
      toast(`Folder "${res.folder.name}" created`, 'success');
    } catch (err) {
      toast(err instanceof Error ? err.message : 'Failed to create folder', 'error');
    }
  };

  const handleDeleteFolder = async (id: string) => {
    if (!window.confirm('Delete this folder? Files inside will remain uncategorized.')) return;
    try {
      await api.deleteMediaFolder(id);
      if (activeFolder === id) setActiveFolder('');
      await load();
      toast('Folder deleted', 'success');
    } catch (err) {
      toast(err instanceof Error ? err.message : 'Failed to delete folder', 'error');
    }
  };

  const handleBulkDelete = async () => {
    if (selectedIds.length === 0) return;
    if (!window.confirm(`Delete ${selectedIds.length} selected media file(s)?`)) return;
    try {
      await api.bulkDeleteMedia(selectedIds);
      setSelectedIds([]);
      toast('Deleted selected assets', 'success');
      await load();
    } catch (err) {
      toast(err instanceof Error ? err.message : 'Bulk delete failed', 'error');
    }
  };

  const handleBulkMove = async () => {
    if (selectedIds.length === 0) return;
    try {
      await api.bulkMoveMedia(selectedIds, moveTarget || null);
      setSelectedIds([]);
      toast('Moved selected assets', 'success');
      await load();
    } catch (err) {
      toast(err instanceof Error ? err.message : 'Bulk move failed', 'error');
    }
  };

  const openEdit = (m: MediaAsset) => {
    setEditing(m);
    setEditAlt(m.alt_text || '');
    setEditTags((m.tags || []).join(', '));
    setEditFolder(m.folder_id || '');
  };

  const saveEdit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!editing) return;
    try {
      await api.updateMedia(editing.id, {
        alt_text: editAlt.trim(),
        folder_id: editFolder || null,
        tags: editTags
          .split(',')
          .map((t) => t.trim())
          .filter(Boolean),
      });
      toast('Media metadata updated', 'success');
      setEditing(null);
      await load();
    } catch (err) {
      toast(err instanceof Error ? err.message : 'Update failed', 'error');
    }
  };

  const toggleSelect = (id: string) => {
    setSelectedIds((prev) => (prev.includes(id) ? prev.filter((x) => x !== id) : [...prev, id]));
  };

  return (
    <div
      className="flex h-full min-h-0 flex-col lg:flex-row"
      onDragOver={(e) => {
        e.preventDefault();
        setDraggingOver(true);
      }}
      onDragLeave={() => setDraggingOver(false)}
      onDrop={(e) => {
        e.preventDefault();
        setDraggingOver(false);
        if (e.dataTransfer.files?.length) void uploadFiles(e.dataTransfer.files);
      }}
    >
      {/* Left Folders Sidebar */}
      <aside className="w-full shrink-0 border-b border-hairline bg-panel p-3 lg:w-60 lg:border-b-0 lg:border-r">
        <p className="mb-2 text-xs font-bold uppercase tracking-wider text-muted">Folders</p>
        <div className="space-y-1">
          <button
            type="button"
            onClick={() => setActiveFolder('')}
            className={`flex w-full items-center justify-between rounded-xl px-3 py-2 text-xs font-semibold transition ${
              activeFolder === '' ? 'bg-brand-soft text-brand-softText' : 'text-fg hover:bg-hover'
            }`}
          >
            <span className="flex items-center gap-2">
              <ImageIcon className="h-3.5 w-3.5" /> All Media
            </span>
            <span className="text-[11px]">{total}</span>
          </button>
          {folders.map((f) => (
            <div
              key={f.id}
              className={`group flex items-center justify-between rounded-xl px-2.5 py-1.5 text-xs transition ${
                activeFolder === f.id ? 'bg-brand-soft font-semibold text-brand-softText' : 'text-fg hover:bg-hover'
              }`}
            >
              <button
                type="button"
                onClick={() => setActiveFolder(f.id)}
                className="flex min-w-0 flex-1 items-center gap-2 text-left"
              >
                <Folder className="h-3.5 w-3.5 shrink-0" />
                <span className="truncate">{f.name}</span>
              </button>
              <button
                type="button"
                onClick={() => void handleDeleteFolder(f.id)}
                className="rounded p-1 text-muted opacity-0 hover:text-red-400 group-hover:opacity-100"
              >
                <Trash2 className="h-3 w-3" />
              </button>
            </div>
          ))}
        </div>

        <form onSubmit={handleCreateFolder} className="mt-3 flex gap-1.5">
          <input
            className="input py-1.5 text-xs"
            placeholder="New folder..."
            value={newFolderName}
            onChange={(e) => setNewFolderName(e.target.value)}
          />
          <button type="submit" className="btn-secondary px-2.5 py-1.5" title="Create folder">
            <FolderPlus className="h-3.5 w-3.5" />
          </button>
        </form>
      </aside>

      {/* Main Media Area */}
      <div className="flex min-w-0 flex-1 flex-col">
        {/* Toolbar */}
        <div className="flex flex-wrap items-center justify-between gap-2 border-b border-hairline px-4 py-3">
          <div className="flex flex-wrap items-center gap-2">
            <div className="relative w-56">
              <Search className="pointer-events-none absolute left-2.5 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-muted" />
              <input
                className="input py-1.5 pl-8 text-xs"
                placeholder="Search by filename or tag..."
                value={search}
                onChange={(e) => setSearch(e.target.value)}
              />
            </div>
            <div className="inline-flex rounded-lg border border-subtle bg-elevated p-0.5 text-xs">
              {['all', 'image', 'video', 'document'].map((t) => (
                <button
                  key={t}
                  type="button"
                  onClick={() => setMediaType(t)}
                  className={`rounded-md px-2.5 py-1 font-semibold capitalize transition ${
                    mediaType === t ? 'bg-brand text-white' : 'text-muted hover:text-fg'
                  }`}
                >
                  {t}
                </button>
              ))}
            </div>
          </div>

          <div className="flex flex-wrap items-center gap-2">
            <button type="button" onClick={() => setUrlModalOpen(true)} className="btn-secondary py-1.5 text-xs">
              <Globe className="h-3.5 w-3.5" /> Import URL
            </button>
            <label className="btn-primary cursor-pointer py-1.5 text-xs">
              {uploading ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Upload className="h-3.5 w-3.5" />}
              Upload Files
              <input
                type="file"
                multiple
                accept="image/*,video/*,.pdf"
                className="hidden"
                onChange={(e) => {
                  if (e.target.files) void uploadFiles(e.target.files);
                  e.target.value = '';
                }}
              />
            </label>
          </div>
        </div>

        {/* Bulk Action Bar */}
        {selectedIds.length > 0 && (
          <div className="flex flex-wrap items-center justify-between gap-2 border-b border-brand/30 bg-brand-soft/40 px-4 py-2 text-xs">
            <span className="font-bold text-brand-softText">{selectedIds.length} selected</span>
            <div className="flex flex-wrap items-center gap-2">
              <select
                className="input w-40 py-1 text-xs"
                value={moveTarget}
                onChange={(e) => setMoveTarget(e.target.value)}
              >
                <option value="">Root (No Folder)</option>
                {folders.map((f) => (
                  <option key={f.id} value={f.id}>
                    {f.name}
                  </option>
                ))}
              </select>
              <button type="button" onClick={() => void handleBulkMove()} className="btn-secondary py-1 text-xs">
                <FolderInput className="h-3.5 w-3.5" /> Move
              </button>
              <button type="button" onClick={() => void handleBulkDelete()} className="btn-danger py-1 text-xs">
                <Trash2 className="h-3.5 w-3.5" /> Bulk Delete
              </button>
              <button type="button" onClick={() => setSelectedIds([])} className="btn-ghost py-1 text-xs">
                Clear
              </button>
            </div>
          </div>
        )}

        {/* Drag-drop overlay hint + Grid */}
        <div
          className={`min-h-0 flex-1 overflow-auto p-4 transition ${
            draggingOver ? 'bg-brand-soft/20 ring-2 ring-inset ring-brand' : ''
          }`}
        >
          {loading ? (
            <div className="flex items-center justify-center py-20 text-muted">
              <Loader2 className="mr-2 h-5 w-5 animate-spin" /> Loading media library...
            </div>
          ) : items.length === 0 ? (
            <div className="flex flex-col items-center justify-center rounded-2xl border border-dashed border-subtle py-20 text-center">
              <Upload className="mb-3 h-10 w-10 text-muted" />
              <p className="text-sm font-bold text-fg">Drop images, videos, or PDFs here</p>
              <p className="mt-1 text-xs text-muted">Newest uploads always appear first with automatic SHA-256 dedup.</p>
            </div>
          ) : (
            <div className="grid grid-cols-2 gap-3 sm:grid-cols-3 md:grid-cols-4 xl:grid-cols-5">
              {items.map((m) => {
                const picked = selectedIds.includes(m.id);
                const url = getMediaUrl(m);
                return (
                  <div
                    key={m.id}
                    className={`group relative flex flex-col overflow-hidden rounded-xl border bg-elevated transition ${
                      picked ? 'border-brand ring-2 ring-brand/40' : 'border-subtle hover:border-brand/50'
                    }`}
                  >
                    <button
                      type="button"
                      onClick={() => toggleSelect(m.id)}
                      className="absolute left-2 top-2 z-10 rounded-md bg-black/60 p-1 text-white"
                      aria-label="Select asset"
                    >
                      {picked ? <CheckSquare className="h-4 w-4 text-brand-softText" /> : <Square className="h-4 w-4" />}
                    </button>
                    <button
                      type="button"
                      onClick={() => openEdit(m)}
                      className="absolute right-2 top-2 z-10 rounded-md bg-black/60 p-1.5 text-white opacity-0 transition group-hover:opacity-100"
                      title="Edit alt text & tags"
                    >
                      <Edit3 className="h-3.5 w-3.5" />
                    </button>

                    <div className="flex aspect-square items-center justify-center overflow-hidden bg-panel">
                      {m.media_type === 'image' ? (
                        <img src={url} alt={m.alt_text || m.original_name} className="h-full w-full object-cover" />
                      ) : m.media_type === 'video' ? (
                        <Film className="h-9 w-9 text-muted" />
                      ) : (
                        <FileText className="h-9 w-9 text-muted" />
                      )}
                    </div>

                    <div className="p-2.5">
                      <p className="truncate text-xs font-semibold text-fg" title={m.original_name}>
                        {m.original_name}
                      </p>
                      <div className="mt-1 flex items-center justify-between text-[10px] text-muted">
                        <span>{formatBytes(m.file_size)}</span>
                        <span>{formatShortDateTime(m.created_at)}</span>
                      </div>
                      {m.tags && m.tags.length > 0 && (
                        <div className="mt-1.5 flex flex-wrap gap-1">
                          {m.tags.slice(0, 3).map((t) => (
                            <span key={t} className="rounded bg-panel px-1.5 py-0.5 text-[9px] text-muted">
                              #{t}
                            </span>
                          ))}
                        </div>
                      )}
                    </div>
                  </div>
                );
              })}
            </div>
          )}
        </div>
      </div>

      {/* Import from URL Modal */}
      {urlModalOpen && (
        <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/65 p-4 backdrop-blur-sm">
          <form onSubmit={handleImportUrl} className="w-full max-w-md rounded-modal border border-subtle bg-panel p-6 shadow-2xl">
            <div className="mb-4 flex items-center justify-between">
              <h3 className="text-base font-bold text-fg">Import Media from URL</h3>
              <button type="button" onClick={() => setUrlModalOpen(false)} className="rounded p-1 text-muted hover:text-fg">
                <X className="h-4 w-4" />
              </button>
            </div>
            <div className="space-y-3">
              <div>
                <label className="mb-1 block text-xs font-semibold text-muted">Public Image/Video URL (SSRF-validated)</label>
                <input
                  type="url"
                  required
                  className="input"
                  placeholder="https://example.com/banner.png"
                  value={importUrl}
                  onChange={(e) => setImportUrl(e.target.value)}
                />
              </div>
              <div>
                <label className="mb-1 block text-xs font-semibold text-muted">Alt Text (optional)</label>
                <input
                  className="input"
                  placeholder="Accessibility description"
                  value={importAlt}
                  onChange={(e) => setImportAlt(e.target.value)}
                />
              </div>
            </div>
            <div className="mt-5 flex justify-end gap-2">
              <button type="button" onClick={() => setUrlModalOpen(false)} className="btn-ghost text-xs">
                Cancel
              </button>
              <button type="submit" disabled={uploading} className="btn-primary text-xs">
                {uploading ? 'Importing...' : 'Import Asset'}
              </button>
            </div>
          </form>
        </div>
      )}

      {/* Edit Alt-Text & Tags Modal */}
      {editing && (
        <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/65 p-4 backdrop-blur-sm">
          <form onSubmit={saveEdit} className="w-full max-w-md rounded-modal border border-subtle bg-panel p-6 shadow-2xl">
            <div className="mb-4 flex items-center justify-between">
              <h3 className="truncate text-base font-bold text-fg">Edit {editing.original_name}</h3>
              <button type="button" onClick={() => setEditing(null)} className="rounded p-1 text-muted hover:text-fg">
                <X className="h-4 w-4" />
              </button>
            </div>
            <div className="space-y-3">
              <div>
                <label className="mb-1 block text-xs font-semibold text-muted">Alt Text</label>
                <textarea
                  rows={2}
                  className="input text-xs"
                  placeholder="Describe this image for screen readers..."
                  value={editAlt}
                  onChange={(e) => setEditAlt(e.target.value)}
                />
              </div>
              <div>
                <label className="mb-1 block text-xs font-semibold text-muted">Tags (comma separated)</label>
                <input
                  className="input text-xs"
                  placeholder="launch, hero, social"
                  value={editTags}
                  onChange={(e) => setEditTags(e.target.value)}
                />
              </div>
              <div>
                <label className="mb-1 block text-xs font-semibold text-muted">Folder</label>
                <select className="input text-xs" value={editFolder} onChange={(e) => setEditFolder(e.target.value)}>
                  <option value="">Root (No Folder)</option>
                  {folders.map((f) => (
                    <option key={f.id} value={f.id}>
                      {f.name}
                    </option>
                  ))}
                </select>
              </div>
            </div>
            <div className="mt-5 flex items-center justify-between">
              <button
                type="button"
                onClick={async () => {
                  if (!window.confirm('Delete this asset?')) return;
                  await api.deleteMedia(editing.id);
                  setEditing(null);
                  toast('Asset deleted', 'success');
                  await load();
                }}
                className="btn-danger text-xs"
              >
                <Trash2 className="h-3.5 w-3.5" /> Delete
              </button>
              <div className="flex gap-2">
                <button type="button" onClick={() => setEditing(null)} className="btn-ghost text-xs">
                  Cancel
                </button>
                <button type="submit" className="btn-primary text-xs">
                  Save
                </button>
              </div>
            </div>
          </form>
        </div>
      )}
    </div>
  );
}
