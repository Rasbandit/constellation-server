// The guest key the server issues to a visitor without an account. It lives in IndexedDB, not
// localStorage and not a cookie (design doc 09 section 3.2).

const DB = 'constellation';
const STORE = 'guest';
const KEY = 'guestKey';

function open(): Promise<IDBDatabase | null> {
  if (typeof indexedDB === 'undefined') return Promise.resolve(null);
  return new Promise((resolve, reject) => {
    const req = indexedDB.open(DB, 1);
    req.onupgradeneeded = () => req.result.createObjectStore(STORE);
    req.onsuccess = () => resolve(req.result);
    req.onerror = () => reject(req.error);
  });
}

async function run<T>(mode: IDBTransactionMode, use: (s: IDBObjectStore) => IDBRequest<T>): Promise<T | null> {
  const db = await open();
  if (!db) return null;
  try {
    return await new Promise<T>((resolve, reject) => {
      const req = use(db.transaction(STORE, mode).objectStore(STORE));
      req.onsuccess = () => resolve(req.result);
      req.onerror = () => reject(req.error);
    });
  } finally {
    db.close();
  }
}

/** The guest key this browser was given (sent as `X-Guest-Key`), if any. */
export async function getGuestKey(): Promise<string | null> {
  return ((await run('readonly', (s) => s.get(KEY))) as string | undefined) ?? null;
}

export async function setGuestKey(key: string): Promise<void> {
  await run('readwrite', (s) => s.put(key, KEY));
}
