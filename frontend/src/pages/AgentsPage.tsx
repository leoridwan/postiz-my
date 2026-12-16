import React, { useCallback, useEffect, useRef, useState } from 'react';
import { Bot, Copy, Loader2, MessageSquarePlus, Send, Sparkles, User as UserIcon } from 'lucide-react';
import { useAuth } from '../context/AuthContext';
import { useToast } from '../context/ToastContext';
import { api } from '../lib/api';
import { formatShortDateTime } from '../lib/platforms';
import type { AiConversation, AiMessage } from '../types/api';

const QUICK_PROMPTS = [
  'Write a 5-part X launch thread announcing our open-source product update',
  'Repurpose a technical blog post into LinkedIn, Bluesky, and Threads variations',
  'Generate 10 high-converting opening hooks for developer tools content',
  'Build a 7-day hashtag & content pillar strategy for an indie SaaS founder',
];

export function AgentsPage({
  onSendToComposer,
}: {
  onSendToComposer: (text: string) => void;
}) {
  const { org } = useAuth();
  const { toast } = useToast();

  const [conversations, setConversations] = useState<AiConversation[]>([]);
  const [activeId, setActiveId] = useState<string | null>(null);
  const [messages, setMessages] = useState<AiMessage[]>([]);
  const [input, setInput] = useState('');
  const [loadingList, setLoadingList] = useState(true);
  const [sending, setSending] = useState(false);
  const bottomRef = useRef<HTMLDivElement>(null);

  const loadConversations = useCallback(async () => {
    setLoadingList(true);
    try {
      const res = await api.listAiConversations();
      const list = Array.isArray(res.conversations) ? res.conversations : [];
      setConversations(list);
      if (list.length > 0 && !activeId) {
        setActiveId(list[0].id);
      }
    } catch (e) {
      toast(e instanceof Error ? e.message : 'Failed to load AI conversations', 'error');
    } finally {
      setLoadingList(false);
    }
  }, [activeId, toast]);

  useEffect(() => {
    void loadConversations();
  }, [org?.id]);

  useEffect(() => {
    if (!activeId) {
      setMessages([]);
      return;
    }
    api
      .listAiMessages(activeId)
      .then((res) => setMessages(Array.isArray(res.messages) ? res.messages : []))
      .catch(() => setMessages([]));
  }, [activeId]);

  useEffect(() => {
    bottomRef.current?.scrollIntoView({ behavior: 'smooth' });
  }, [messages]);

  const handleNewChat = async () => {
    try {
      const res = await api.createAiConversation('New Content Session');
      setConversations((prev) => [res.conversation, ...prev]);
      setActiveId(res.conversation.id);
      setMessages([]);
    } catch (e) {
      toast(e instanceof Error ? e.message : 'Failed to start chat', 'error');
    }
  };

  const sendMessage = async (text: string) => {
    const clean = text.trim();
    if (!clean || sending) return;
    setSending(true);
    setInput('');
    try {
      let convId = activeId;
      if (!convId) {
        const created = await api.createAiConversation(clean.slice(0, 48));
        convId = created.conversation.id;
        setConversations((prev) => [created.conversation, ...prev]);
        setActiveId(convId);
      }
      const optimistic: AiMessage = {
        id: `temp-${Date.now()}`,
        role: 'user',
        content: clean,
        created_at: new Date().toISOString(),
      };
      setMessages((prev) => [...prev, optimistic]);
      const res = await api.chatAi(convId, clean);
      setMessages((prev) => [...prev, res.assistant_message]);
    } catch (e) {
      toast(e instanceof Error ? e.message : 'AI chat error (check AI Provider Setup in Settings)', 'error');
    } finally {
      setSending(false);
    }
  };

  return (
    <div className="flex h-full min-h-0 flex-col lg:flex-row">
      {/* Left Conversation List */}
      <aside className="flex w-full shrink-0 flex-col border-b border-hairline bg-panel p-3 lg:w-64 lg:border-b-0 lg:border-r">
        <button type="button" onClick={() => void handleNewChat()} className="btn-ai w-full text-xs">
          <MessageSquarePlus className="h-4 w-4" /> New Copilot Chat
        </button>
        <div className="mt-3 max-h-40 space-y-1 overflow-y-auto lg:max-h-none lg:flex-1">
          {loadingList ? (
            <p className="py-4 text-center text-xs text-muted">Loading...</p>
          ) : conversations.length === 0 ? (
            <p className="py-4 text-center text-xs text-muted">No conversations yet.</p>
          ) : (
            conversations.map((c) => (
              <button
                key={c.id}
                type="button"
                onClick={() => setActiveId(c.id)}
                className={`block w-full truncate rounded-xl px-3 py-2 text-left text-xs transition ${
                  activeId === c.id ? 'bg-brand-soft font-semibold text-brand-softText' : 'text-fg hover:bg-hover'
                }`}
              >
                {c.title}
              </button>
            ))
          )}
        </div>
      </aside>

      {/* Chat Workspace */}
      <div className="flex min-w-0 flex-1 flex-col">
        <div className="min-h-0 flex-1 overflow-y-auto p-4 lg:p-6">
          {messages.length === 0 ? (
            <div className="mx-auto max-w-2xl py-10 text-center">
              <div className="mx-auto mb-3 flex h-12 w-12 items-center justify-center rounded-2xl bg-ai/15 text-ai">
                <Sparkles className="h-6 w-6" />
              </div>
              <h2 className="text-lg font-bold text-fg">AI Content Copilot</h2>
              <p className="mt-1 text-xs text-muted">
                Draft platform-native copy, launch threads, and hashtag sets — then send directly to the Composer.
              </p>
              <div className="mt-6 grid grid-cols-1 gap-2 sm:grid-cols-2">
                {QUICK_PROMPTS.map((q) => (
                  <button
                    key={q}
                    type="button"
                    onClick={() => void sendMessage(q)}
                    className="rounded-xl border border-subtle bg-elevated p-3 text-left text-xs text-fg transition hover:border-ai hover:bg-hover"
                  >
                    {q}
                  </button>
                ))}
              </div>
            </div>
          ) : (
            <div className="mx-auto max-w-3xl space-y-4">
              {messages.map((m) => (
                <div
                  key={m.id}
                  className={`flex gap-3 ${m.role === 'user' ? 'justify-end' : 'justify-start'}`}
                >
                  {m.role !== 'user' && (
                    <span className="flex h-8 w-8 shrink-0 items-center justify-center rounded-xl bg-ai text-white">
                      <Bot className="h-4 w-4" />
                    </span>
                  )}
                  <div
                    className={`max-w-[85%] rounded-2xl p-3.5 text-sm ${
                      m.role === 'user'
                        ? 'bg-brand text-white'
                        : 'border border-subtle bg-elevated text-fg'
                    }`}
                  >
                    <p className="whitespace-pre-wrap leading-relaxed">{m.content}</p>
                    <div className="mt-2 flex items-center justify-between gap-3 text-[10px] opacity-75">
                      <span>{formatShortDateTime(m.created_at)}</span>
                      {m.role === 'assistant' && (
                        <div className="flex items-center gap-2">
                          <button
                            type="button"
                            onClick={() => {
                              void navigator.clipboard?.writeText(m.content);
                              toast('Copied response', 'success');
                            }}
                            className="inline-flex items-center gap-1 hover:underline"
                          >
                            <Copy className="h-3 w-3" /> Copy
                          </button>
                          <button
                            type="button"
                            onClick={() => onSendToComposer(m.content)}
                            className="inline-flex items-center gap-1 font-bold text-brand-softText hover:underline"
                          >
                            <Sparkles className="h-3 w-3" /> Send to Composer
                          </button>
                        </div>
                      )}
                    </div>
                  </div>
                  {m.role === 'user' && (
                    <span className="flex h-8 w-8 shrink-0 items-center justify-center rounded-xl bg-elevated text-muted">
                      <UserIcon className="h-4 w-4" />
                    </span>
                  )}
                </div>
              ))}
              {sending && (
                <div className="flex items-center gap-2 text-xs text-muted">
                  <Loader2 className="h-4 w-4 animate-spin text-ai" /> Thinking...
                </div>
              )}
              <div ref={bottomRef} />
            </div>
          )}
        </div>

        {/* Input Composer */}
        <form
          onSubmit={(e) => {
            e.preventDefault();
            void sendMessage(input);
          }}
          className="border-t border-hairline bg-panel p-3 lg:p-4"
        >
          <div className="mx-auto flex max-w-3xl gap-2">
            <input
              className="input flex-1"
              placeholder="Ask AI Copilot to draft a post, rewrite copy, or brainstorm hooks..."
              value={input}
              onChange={(e) => setInput(e.target.value)}
            />
            <button type="submit" disabled={sending || !input.trim()} className="btn-ai px-4">
              <Send className="h-4 w-4" />
            </button>
          </div>
        </form>
      </div>
    </div>
  );
}
