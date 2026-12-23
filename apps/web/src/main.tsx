import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import { App } from './App';
import { selectBridge } from './bridge/selectBridge';
import { createEngineController } from './store/engineController';
import { useGraphStore } from './store/graphStore';
import { useRunsStore } from './store/runsStore';
import './styles.css';

const bridge = selectBridge();
useGraphStore.getState().attachBridge(bridge);
useRunsStore.getState().attachBridge(bridge);

const controller = createEngineController(bridge, useGraphStore, useRunsStore);
controller.start();
bridge.connect(controller.handlers);

const root = document.getElementById('root');
if (root) {
  createRoot(root).render(
    <StrictMode>
      <App controller={controller} />
    </StrictMode>,
  );
}
