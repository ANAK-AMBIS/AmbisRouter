import { usableKey } from './keys';

export type Json = any;

export class ApiFailure extends Error {
  constructor(
    message: string,
    readonly status: number,
    readonly body: string,
  ) {
    super(message);
  }
}

/** `/api` mengirim `{"error": "..."}`, `/v1` mengirim `{"error": {"message": "..."}}`. */
function errorMessage(text: string, status: number): string {
  try {
    const error = JSON.parse(text)?.error;
    const message = typeof error === 'string' ? error : error?.message;
    if (typeof message === 'string' && message) return message;
  } catch {
    // bukan JSON
  }
  return text || `HTTP ${status}`;
}

const unauthorizedHandlers = new Set<() => void>();

export function onUnauthorized(fn: () => void): () => void {
  unauthorizedHandlers.add(fn);
  return () => unauthorizedHandlers.delete(fn);
}

async function request(
  method: string,
  url: string,
  body?: unknown,
  apiKey?: string,
): Promise<Json> {
  const headers: Record<string, string> = { Accept: 'application/json' };
  if (apiKey) headers.Authorization = `Bearer ${apiKey}`;
  if (body !== undefined) headers['Content-Type'] = 'application/json';

  let response: Response;
  try {
    response = await fetch(url, {
      method,
      headers,
      credentials: 'include',
      body: body === undefined ? undefined : JSON.stringify(body),
    });
  } catch (e) {
    throw new ApiFailure(String(e), 0, String(e));
  }

  if (!response.ok) {
    const text = await response.text().catch(() => '');
    // 401 dari /v1 berarti API key, bukan sesi dashboard.
    if (response.status === 401 && url.startsWith('/api/')) unauthorizedHandlers.forEach((fn) => fn());
    throw new ApiFailure(errorMessage(text, response.status), response.status, text);
  }
  if (response.status === 204) return null;
  const text = await response.text();
  return text ? JSON.parse(text) : null;
}

/** API key yang masih bisa dipakai, supaya Playground dan daftar model bisa memakai /v1. */
let gatewayKey: string | undefined;

async function gateway(method: string, path: string, body?: unknown): Promise<Json> {
  const cached = gatewayKey !== undefined;
  if (!gatewayKey) {
    const keys = await request('GET', '/api/keys');
    const active = Array.isArray(keys) ? usableKey(keys) : undefined;
    if (active) {
      const id = encodeURIComponent(active.id);
      gatewayKey = (await request('GET', `/api/keys/${id}/reveal`)).key;
    }
  }
  try {
    return await request(method, `/${path}`, body, gatewayKey);
  } catch (e) {
    const spent = e instanceof ApiFailure && e.body.includes('"quota_exceeded"');
    if (!(e instanceof ApiFailure) || (e.status !== 401 && !spent)) throw e;
    gatewayKey = undefined;
    // Kunci yang tersimpan mungkin sudah dihapus atau habis batasnya; coba sekali lagi dengan yang masih ada.
    if (cached) return gateway(method, path, body);
    if (spent) throw e;
    throw new ApiFailure('Buat API key dulu di menu Endpoint & Key.', 401, e.body);
  }
}

export const api = {
  get: (path: string) => request('GET', `/api${path}`),
  post: (path: string, body: unknown = {}) => request('POST', `/api${path}`, body),
  put: (path: string, body: unknown) => request('PUT', `/api${path}`, body),
  patch: (path: string, body: unknown) => request('PATCH', `/api${path}`, body),
  del: (path: string, body: unknown = {}) => request('DELETE', `/api${path}`, body),
  plainGet: (path: string) => gateway('GET', path),
  plainPost: (path: string, body: unknown) => gateway('POST', path, body),
};
