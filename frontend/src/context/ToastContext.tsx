import React, { createContext, useCallback, useContext, useState } from 'react';
import { AlertCircle, CheckCircle2, Info, X } from 'lucide-react';

export type ToastType = 'success' | 'error' | 'info' | 'warning';

interface ToastItem {
  id: string;
  type: ToastType;
  title: string;
  description?: string;
}

interface ToastContextValue {
  toast: (title: string, type?: ToastType, description?: string) => void;
}

const ToastContext = createContext<ToastContextValue>({
  toast: () => {},
});

export function ToastProvider({ children }: { children: React.ReactNode }) {
  const [items, setItems] = useState<ToastItem[]>([]);

  const dismiss = useCallback((id: string) => {
    setItems((prev) => prev.filter((item) => item.id !== id));
  }, []);

  const toast = useCallback(
    (title: string, type: ToastType = 'info', description?: string) => {
      const id = `${Date.now()}-${Math.random().toString(36).slice(2, 8)}`;
      setItems((prev) => [...prev.slice(-4), { id, type, title, description }]);
      window.setTimeout(() => dismiss(id), type === 'error' ? 5500 : 3500);
    },
    [dismiss]
  );

  return (
    <ToastContext.Provider value={{ toast }}>
      {children}
      <div
        aria-live="polite"
        className="pointer-events-none fixed bottom-20 right-4 z-[90] flex w-[calc(100vw-2rem)] max-w-sm flex-col gap-2 lg:bottom-5"
      >
        {items.map((item) => (
          <div
            key={item.id}
            className={`pointer-events-auto flex items-start gap-3 rounded-xl border bg-panel p-3.5 shadow-xl ${
              item.type === 'error'
                ? 'border-red-500/40'
                : item.type === 'success'
                  ? 'border-emerald-500/40'
                  : item.type === 'warning'
                    ? 'border-amber-500/40'
                    : 'border-subtle'
            }`}
          >
            {item.type === 'success' && <CheckCircle2 className="mt-0.5 h-4 w-4 shrink-0 text-emerald-400" />}
            {item.type === 'error' && <AlertCircle className="mt-0.5 h-4 w-4 shrink-0 text-red-400" />}
            {item.type === 'warning' && <AlertCircle className="mt-0.5 h-4 w-4 shrink-0 text-amber-400" />}
            {item.type === 'info' && <Info className="mt-0.5 h-4 w-4 shrink-0 text-brand" />}
            <div className="min-w-0 flex-1 overflow-hidden">
              <p className="break-words text-sm font-semibold text-fg [overflow-wrap:anywhere]">{item.title}</p>
              {item.description && (
                <p className="mt-0.5 break-words text-xs text-muted [overflow-wrap:anywhere]">{item.description}</p>
              )}
            </div>
            <button
              type="button"
              onClick={() => dismiss(item.id)}
              className="rounded p-1 text-muted hover:bg-hover hover:text-fg"
              aria-label="Dismiss notification"
            >
              <X className="h-3.5 w-3.5" />
            </button>
          </div>
        ))}
      </div>
    </ToastContext.Provider>
  );
}

export function useToast() {
  return useContext(ToastContext);
}
