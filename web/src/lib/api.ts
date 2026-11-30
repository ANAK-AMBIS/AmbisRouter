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

const unauthorizedHandlers = new Set<() => void>();

export function onUnauthorized(fn: () => void): () => void {
  unauthorizedHandlers.add(fn);
  return () => unauthorizedHandlers.delete(fn);
}

async function request(method: string, url: string, body?: unknown): Promise<Json> {
  const headers: Record<string, string> = { Accept: 'application/json' };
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
    if (response.status === 401) unauthorizedHandlers.forEach((fn) => fn());
    throw new ApiFailure(text || `HTTP ${response.status}`, response.status, text);
  }
  if (response.status === 204) return null;
  const text = await response.text();
  return text ? JSON.parse(text) : null;
}

export const api = {
  get: (path: string) => request('GET', `/api${path}`),
  post: (path: string, body: unknown = {}) => request('POST', `/api${path}`, body),
  put: (path: string, body: unknown) => request('PUT', `/api${path}`, body),
  patch: (path: string, body: unknown) => request('PATCH', `/api${path}`, body),
  del: (path: string, body: unknown = {}) => request('DELETE', `/api${path}`, body),
  plainGet: (path: string) => request('GET', `/${path}`),
  plainPost: (path: string, body: unknown) => request('POST', `/${path}`, body),
};
