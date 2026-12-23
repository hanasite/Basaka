import { GraphCanvas } from './components/GraphCanvas';
import { StatusBar } from './components/StatusBar';
import { Sidebar } from './components/Sidebar';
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
        <Sidebar />
      </main>
    </div>
  );
}
