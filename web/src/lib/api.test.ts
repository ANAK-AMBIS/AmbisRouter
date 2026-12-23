import { beforeEach, describe, expect, it, vi } from 'vitest';
import { api, ApiFailure, onUnauthorized } from './api';

describe('api', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
  });

  it('uses /api prefix and includes cookies', async () => {
    const fetchMock = vi.fn().mockResolvedValue(new Response('{"ok":true}', { status: 200 }));
    vi.stubGlobal('fetch', fetchMock);
    await api.get('/connections');
    expect(fetchMock).toHaveBeenCalledWith('/api/connections', expect.objectContaining({
      method: 'GET',
      credentials: 'include',
    }));
  });

  it('calls /v1 with an active API key and never ends the dashboard session', async () => {
    const handler = vi.fn();
    const off = onUnauthorized(handler);
    let stored = 'sk-lama';
    const fetchMock = vi.fn(async (url: string, init: RequestInit) => {
      if (url === '/api/keys') return new Response('[{"id":"mati","isActive":false},{"id":"k1","isActive":true}]');
      if (url === '/api/keys/k1/reveal') return new Response(JSON.stringify({ key: stored }));
      const sent = (init.headers as Record<string, string>).Authorization;
      return sent === `Bearer ${stored}`
        ? new Response('{"data":[]}')
        : new Response('{"error":"invalid api key"}', { status: 401 });
    });
    vi.stubGlobal('fetch', fetchMock);

    await expect(api.plainGet('v1/models')).resolves.toEqual({ data: [] });
    expect(fetchMock.mock.calls.at(-1)?.[0]).toBe('/v1/models');

    // Kunci lama dihapus dan diganti: diambil ulang tanpa gagal.
    stored = 'sk-baru';
    await expect(api.plainGet('v1/models')).resolves.toEqual({ data: [] });
    expect(handler).not.toHaveBeenCalled();
    off();
  });

  it('shows the server error text instead of raw JSON', async () => {
    vi.stubGlobal('fetch', vi.fn(async () => new Response('{"error":"Invalid password"}', { status: 400 })));
    await expect(api.post('/auth/login')).rejects.toThrow(/^Invalid password$/);
  });

  it('raises ApiFailure and notifies on 401', async () => {
    const handler = vi.fn();
    const off = onUnauthorized(handler);
    vi.stubGlobal('fetch', vi.fn().mockResolvedValue(new Response('unauthorized', { status: 401 })));
    await expect(api.get('/keys')).rejects.toBeInstanceOf(ApiFailure);
    expect(handler).toHaveBeenCalledOnce();
    off();
  });
});
