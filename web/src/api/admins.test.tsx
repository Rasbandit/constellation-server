import { renderToString } from 'react-dom/server';
import { MemoryRouter } from 'react-router-dom';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { AdminsView } from '../pages/Admins';
import { siteAdmins } from '../../mock/admins';
import { api } from './client';

afterEach(() => vi.unstubAllGlobals());

const html = (node: JSX.Element) => renderToString(<MemoryRouter>{node}</MemoryRouter>);
const none = () => undefined;

describe('the admins page', () => {
  it('lists admins, marks the ones the server sets, and offers to remove the others', () => {
    const list = { admins: [{ name: 'ann', server: false }, { name: 'todd', server: true }] };
    const out = html(<AdminsView list={list} onChange={none} me="ann" />);
    expect(out).toContain('ann');
    expect(out).toContain('(you)');
    expect(out).toContain('Set in the server');
    expect(out.match(/>Remove</g)).toHaveLength(1);
    expect(out).toContain('Make admin');
  });

  it('never offers to remove the last admin', () => {
    const out = html(<AdminsView list={{ admins: [{ name: 'ann', server: false }] }} onChange={none} me="ann" />);
    expect(out).not.toContain('>Remove<');
    expect(out).toContain('The last admin stays');
  });

  it('calls the admin routes the server has', async () => {
    const calls: { method: string; path: string }[] = [];
    vi.stubGlobal('fetch', async (path: string, init: RequestInit = {}) => {
      calls.push({ method: init.method ?? 'GET', path });
      return new Response(JSON.stringify({ admins: [] }), { status: 200 });
    });
    await api.siteAdmins.list();
    await api.siteAdmins.add('Bo Ann');
    await api.siteAdmins.remove('bo');
    expect(calls).toEqual([
      { method: 'GET', path: '/api/admins' },
      { method: 'PUT', path: '/api/admins/Bo%20Ann' },
      { method: 'DELETE', path: '/api/admins/bo' },
    ]);
  });

  it('stub: adds an account, refuses an unknown one, keeps the server-set admin', () => {
    expect(siteAdmins.add('Wren').admins.map((a) => a.name)).toContain('wren');
    expect(() => siteAdmins.add('nobody')).toThrow('no such account');
    expect(() => siteAdmins.remove('todd')).toThrow('remove it there');
    expect(siteAdmins.remove('wren').admins.map((a) => a.name)).not.toContain('wren');
  });
});
