// Bridge selection: Tauri runtime gets the desktop bridge (connection info and
// folder picker over IPC, data plane still loopback HTTP/WS); a plain browser
// uses HttpBridge with dev env / hash token fallback.

import { DesktopBridge } from './DesktopBridge';
import { HttpBridge } from './HttpBridge';
import type { EngineConnection, PlatformBridge } from './types';

const DEV_FALLBACK_BASE_URL = 'http://127.0.0.1:19876';

export function resolveDevConnection(): EngineConnection {
  const env = import.meta.env;
  const baseUrl =
    (typeof env.VITE_BASAKA_ENGINE_URL === 'string' && env.VITE_BASAKA_ENGINE_URL) ||
    DEV_FALLBACK_BASE_URL;
  let token =
    typeof env.VITE_BASAKA_ENGINE_TOKEN === 'string' ? env.VITE_BASAKA_ENGINE_TOKEN : '';
  if (!token && typeof window !== 'undefined' && window.location?.hash) {
    const hash = window.location.hash;
    if (hash.startsWith('#token=')) {
      token = decodeURIComponent(hash.slice('#token='.length));
    }
  }
  return { baseUrl, token };
}

function isTauriRuntime(): boolean {
  return typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;
}

export function selectBridge(): PlatformBridge {
  if (isTauriRuntime()) {
    return new DesktopBridge();
  }
  return new HttpBridge(resolveDevConnection());
}
