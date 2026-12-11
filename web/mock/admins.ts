import type { SiteAdmins } from '../src/api/client';
import { NotFound } from './store';
import { STUB_USER } from './games';

// Stub of the server's admins (`/api/admins`, crates/server/src/site_admins.rs). Same paths and
// shapes. The stub user `you` is an admin; `todd` stands for a name the server's settings set.
// Any username but `nobody` counts as an existing account.

class Conflict extends Error {
  status = 409;
}

const server = new Set(['todd']);
const roles = new Set([STUB_USER, 'kestrel']);

function view(): SiteAdmins {
  const names = [...new Set([...server, ...roles])].sort();
  return { admins: names.map((name) => ({ name, server: server.has(name) })) };
}

export const siteAdmins = {
  list: view,
  add(name: string): SiteAdmins {
    const n = name.toLowerCase();
    if (n === 'nobody') throw new NotFound('no such account');
    roles.add(n);
    return view();
  },
  remove(name: string): SiteAdmins {
    const n = name.toLowerCase();
    if (server.has(n)) throw new Conflict('the server sets that admin (CONSTELLATION_ADMINS); remove it there');
    if (!roles.has(n)) throw new NotFound('that account is not an admin');
    if (view().admins.length === 1) throw new Conflict('a server keeps at least one admin');
    roles.delete(n);
    return view();
  },
};
