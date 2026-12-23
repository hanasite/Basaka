import { useState } from 'react';
import { useGraphStore } from '../store/graphStore';
import { useRunsStore } from '../store/runsStore';
import { useUiStore } from '../store/uiStore';
import type { Conversation, Run } from '../engine/types';

function isLiveRun(run: Run): boolean {
  return (
    run.state === 'created' ||
    run.state === 'starting' ||
    run.state === 'running' ||
    run.state === 'waiting_for_input' ||
    run.state === 'needs_review'
  );
}

export function ConversationPanel() {
  const conversations = useRunsStore((state) => state.conversations);
  const runs = useRunsStore((state) => state.runs);
  const profiles = useRunsStore((state) => state.profiles);
  const startConversation = useRunsStore((state) => state.startConversation);
  const startRun = useRunsStore((state) => state.startRun);
  const stopRun = useRunsStore((state) => state.stopRun);
  const archiveConversation = useRunsStore((state) => state.archiveConversation);
  const selectRun = useRunsStore((state) => state.selectRun);
  const worktrees = useGraphStore((state) => state.worktrees);
  const selectedConversationId = useUiStore((state) => state.selectedConversationId);
  const selectConversation = useUiStore((state) => state.selectConversation);

  const defaultProfile =
    profiles.find((profile) => profile.is_default)?.id ?? profiles[0]?.id ?? 'claude-default';

  const [worktreeId, setWorktreeId] = useState('');
  const [profileId, setProfileId] = useState('');
  const [error, setError] = useState<string | null>(null);

  const latestRunFor = (conversationId: string): Run | undefined => {
    let latest: Run | undefined;
    for (const run of runs) {
      if (run.conversation_id === conversationId) {
        latest = run;
      }
    }
    return latest;
  };

  const onCreate = async () => {
    setError(null);
    try {
      await startConversation(worktreeId || undefined, profileId || defaultProfile);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const onSelect = (conversation: Conversation) => {
    selectConversation(conversation.id);
    const latest = latestRunFor(conversation.id);
    if (latest) {
      selectRun(latest.id);
    }
  };

  return (
    <section className="panel" aria-label="Conversations">
      <div className="conversation-form">
        <label>
          Worktree
          <select
            aria-label="Conversation worktree"
            value={worktreeId}
            onChange={(event) => setWorktreeId(event.target.value)}
          >
            <option value="">None</option>
            {worktrees.map((worktree) => (
              <option key={worktree.id} value={worktree.id}>
                {worktree.path}
              </option>
            ))}
          </select>
        </label>
        <label>
          Profile
          <select
            aria-label="Profile"
            value={profileId || defaultProfile}
            onChange={(event) => setProfileId(event.target.value)}
          >
            {profiles.length === 0 ? (
              <option value={defaultProfile}>{defaultProfile}</option>
            ) : (
              profiles.map((profile) => (
                <option key={profile.id} value={profile.id}>
                  {profile.id}
                </option>
              ))
            )}
          </select>
        </label>
        <button type="button" onClick={() => void onCreate()}>
          New conversation
        </button>
        {error ? (
          <p className="panel__error" role="alert">
            {error}
          </p>
        ) : null}
      </div>

      <ul className="panel__list">
        {conversations.map((conversation) => {
          const latest = latestRunFor(conversation.id);
          const live = latest && isLiveRun(latest) ? latest : undefined;
          return (
            <li
              key={conversation.id}
              className={`conversation-row ${
                selectedConversationId === conversation.id ? 'conversation-row--selected' : ''
              }`}
            >
              <button
                type="button"
                className="conversation-row__title"
                aria-label={`Select conversation ${conversation.title || conversation.id}`}
                onClick={() => onSelect(conversation)}
              >
                {conversation.title || conversation.id}
              </button>
              <div className="conversation-row__meta">
                <span>{conversation.state}</span>
                {conversation.worktree_id ? <span>wt: {conversation.worktree_id}</span> : null}
                {conversation.provider_session_id ? (
                  <span>session: {conversation.provider_session_id}</span>
                ) : null}
              </div>
              {latest ? (
                <div className="conversation-row__run">
                  <span>
                    {latest.state} · {latest.observation}
                  </span>
                  <button type="button" onClick={() => selectRun(latest.id)}>
                    Open terminal
                  </button>
                </div>
              ) : null}
              <div className="conversation-row__actions">
                <button type="button" onClick={() => void startRun(conversation.id)}>
                  Start run
                </button>
                {live ? (
                  <button type="button" onClick={() => void stopRun(live.id)}>
                    Stop run
                  </button>
                ) : null}
                <button type="button" onClick={() => void archiveConversation(conversation.id)}>
                  Archive
                </button>
              </div>
            </li>
          );
        })}
      </ul>
    </section>
  );
}
