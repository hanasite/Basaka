// Dev/web bridge selection. Task 8 replaces this body with Tauri detection.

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

export function selectBridge(): PlatformBridge {
  return new HttpBridge(resolveDevConnection());
}
