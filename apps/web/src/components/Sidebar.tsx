import { useUiStore } from '../store/uiStore';
import { useRunsStore } from '../store/runsStore';
import type { SidebarTab } from '../store/uiStore';
import { CommitDetails } from './CommitDetails';
import { WorktreePanel } from './WorktreePanel';
import { ConversationPanel } from './ConversationPanel';
import { MemoryChangesPanel } from './MemoryChangesPanel';
import { TerminalPanel } from './TerminalPanel';
import { LaneSettings } from './LaneSettings';

const TABS: Array<{ id: SidebarTab; label: string }> = [
  { id: 'commit', label: 'Commit' },
  { id: 'worktrees', label: 'Worktrees' },
  { id: 'conversations', label: 'Conversations' },
  { id: 'lanes', label: 'Lanes' },
];

export function Sidebar() {
  const sidebarTab = useUiStore((state) => state.sidebarTab);
  const setSidebarTab = useUiStore((state) => state.setSidebarTab);
  const selectedConversationId = useUiStore((state) => state.selectedConversationId);
  const activeRunId = useRunsStore((state) => state.activeRunId);

  return (
    <aside className="sidebar" aria-label="Sidebar">
      <nav className="sidebar__tabs" role="tablist">
        {TABS.map((tab) => (
          <button
            key={tab.id}
            type="button"
            role="tab"
            aria-selected={sidebarTab === tab.id}
            className={`sidebar__tab ${sidebarTab === tab.id ? 'sidebar__tab--active' : ''}`}
            onClick={() => setSidebarTab(tab.id)}
          >
            {tab.label}
          </button>
        ))}
      </nav>
      <div className="sidebar__content">
        {sidebarTab === 'commit' ? <CommitDetails /> : null}
        {sidebarTab === 'worktrees' ? <WorktreePanel /> : null}
        {sidebarTab === 'conversations' ? (
          <>
            <ConversationPanel />
            {selectedConversationId ? (
              <MemoryChangesPanel conversationId={selectedConversationId} />
            ) : null}
            {activeRunId ? <TerminalPanel /> : null}
          </>
        ) : null}
        {sidebarTab === 'lanes' ? <LaneSettings /> : null}
      </div>
    </aside>
  );
}
