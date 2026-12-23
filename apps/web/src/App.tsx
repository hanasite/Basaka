import { GraphCanvas } from './components/GraphCanvas';
import { StatusBar } from './components/StatusBar';
import type { EngineController } from './store/engineController';

export interface AppProps {
  controller?: EngineController;
}

export function App({ controller }: AppProps = {}) {
  return (
    <div className="app">
      <StatusBar controller={controller} />
      <main className="app-main">
        <GraphCanvas />
        <aside className="sidebar" aria-label="Sidebar">
          <h2>Sidebar</h2>
          <p>Select a commit to inspect it.</p>
        </aside>
      </main>
    </div>
  );
}
