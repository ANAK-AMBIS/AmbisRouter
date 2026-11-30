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

  it('does not prefix /v1 endpoints', async () => {
    const fetchMock = vi.fn().mockResolvedValue(new Response('{"data":[]}', { status: 200 }));
    vi.stubGlobal('fetch', fetchMock);
    await api.plainGet('v1/models');
    expect(fetchMock.mock.calls[0][0]).toBe('/v1/models');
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
