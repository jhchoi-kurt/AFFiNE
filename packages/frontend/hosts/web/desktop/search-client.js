// @ts-check

/**
 * The block search of Web Desktop on the page side.
 *
 * `start.js` imports this module at the first search, and the client starts
 * the search worker (`search-worker.js` with `search-worker.wasm`) at that
 * search too. A page that never searches loads neither.
 *
 * The worker keeps an index snapshot of each workspace store in the IndexedDB
 * database `affine-search-cache`.
 */

/** The IndexedDB database that keeps the index snapshots. */
export const SEARCH_CACHE_DB = 'affine-search-cache';
const SEARCH_CACHE_VERSION = 1;
/** The object store of the snapshots: `{ key: <store database name>, bytes }`. */
export const SEARCH_CACHE_STORE = 'indexes';

/**
 * @template T
 * @param {IDBRequest<T>} request
 * @returns {Promise<T>}
 */
function settled(request) {
  return new Promise((resolve, reject) => {
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error);
  });
}

/**
 * Opens the snapshot cache. The connection closes itself when another
 * connection deletes or upgrades the database.
 *
 * @param {IDBFactory} indexedDB
 * @returns {Promise<IDBDatabase>}
 */
export function openSearchCache(indexedDB) {
  const request = indexedDB.open(SEARCH_CACHE_DB, SEARCH_CACHE_VERSION);
  request.onupgradeneeded = () => {
    if (!request.result.objectStoreNames.contains(SEARCH_CACHE_STORE)) {
      request.result.createObjectStore(SEARCH_CACHE_STORE, { keyPath: 'key' });
    }
  };
  return settled(request).then(db => {
    db.onversionchange = () => db.close();
    return db;
  });
}

/**
 * Deletes the snapshot of store `dbName`.
 *
 * @param {IDBDatabase} cache
 * @param {string} dbName
 */
export function deleteSearchSnapshot(cache, dbName) {
  const tx = cache.transaction(SEARCH_CACHE_STORE, 'readwrite');
  tx.objectStore(SEARCH_CACHE_STORE).delete(dbName);
  tx.commit?.();
  return new Promise((resolve, reject) => {
    tx.oncomplete = () => resolve(undefined);
    tx.onabort = () => reject(tx.error);
  });
}

/**
 * @typedef {{ docId: string, blockId: string, snippet: Array<{ text: string, matched: boolean }> }} BlockHit
 */

/**
 * Creates the page side of the block search.
 *
 * Each search gets a larger request ID. A new search rejects the searches that
 * wait, and the worker stops their work at its next step. When the browser
 * cannot start the worker or the worker cannot load its Wasm module, every
 * search rejects at once, and Quick Search shows its title results only.
 *
 * @param {{
 *   Worker?: typeof Worker,
 *   indexedDB?: IDBFactory,
 *   location?: { href: string },
 * }} env
 * @param {{ script?: string, wasm?: string }} [assets] The URLs of
 * `workers.search` in the desktop manifest. Without them, the worker and its
 * Wasm module are `search-worker.js` and `search-worker.wasm` beside this
 * module.
 */
export function createSearchClient(env, assets = {}) {
  const base = env.location?.href ?? import.meta.url;
  const script = new URL(
    assets.script || new URL('./search-worker.js', import.meta.url).href,
    base
  ).href;
  const wasm = new URL(
    assets.wasm || new URL('./search-worker.wasm', script).href,
    base
  ).href;

  /** @type {Worker | null} */
  let worker = null;
  let failed = false;
  let nextId = 0;
  /** @type {Map<number, { resolve: (hits: BlockHit[]) => void, reject: (error: Error) => void }>} */
  const waiting = new Map();
  /** The forgets that wait for the worker, which answer whether it deleted the snapshot. */
  /** @type {Map<number, (deleted: boolean) => void>} */
  const forgets = new Map();
  /** @param {Error} error */
  const rejectWaiting = error => {
    for (const { reject } of waiting.values()) reject(error);
    waiting.clear();
  };

  /** @param {string} message */
  const fail = message => {
    if (failed) return;
    failed = true;
    worker?.terminate();
    worker = null;
    console.warn('AFFiNE Desktop searches titles only:', message);
    rejectWaiting(new Error(message));
    for (const done of forgets.values()) done(false);
    forgets.clear();
  };

  const start = () => {
    if (worker || failed) return worker;
    const WorkerImpl = env.Worker;
    if (typeof WorkerImpl !== 'function') {
      fail('Web Workers are unavailable');
      return null;
    }
    try {
      worker = new WorkerImpl(script, {
        type: 'module',
        name: 'affine-search',
      });
    } catch (error) {
      fail(String(/** @type {Error} */ (error)?.message ?? error));
      return null;
    }
    worker.onmessage = ({ data }) => {
      if (data?.type === 'failed') {
        fail(String(data.message));
        return;
      }
      if (data?.type === 'forgotten') {
        forgets.get(data.id)?.(!data.message);
        forgets.delete(data.id);
        return;
      }
      const request = waiting.get(data?.id);
      if (!request) return;
      waiting.delete(data.id);
      if (data.type === 'hits') request.resolve(data.hits);
      else request.reject(new Error(String(data.message)));
    };
    worker.onerror = event => {
      event.preventDefault?.();
      fail(event.message || 'The search worker stopped');
    };
    worker.postMessage({ type: 'init', wasm });
    return worker;
  };

  return {
    /**
     * Searches the blocks of workspace `workspaceId` in its store `dbName`.
     *
     * @param {string} dbName
     * @param {string} workspaceId
     * @param {string} query
     * @param {boolean} [changed] The page wrote to the store since its last
     * search, so the worker reads the clocks before this search.
     * @returns {Promise<BlockHit[]>}
     */
    searchBlocks(dbName, workspaceId, query, changed = false) {
      const target = start();
      if (!target) return Promise.reject(new Error('Block search is off'));
      rejectWaiting(new Error('A newer search replaced this search'));
      const id = ++nextId;
      return new Promise((resolve, reject) => {
        waiting.set(id, { resolve, reject });
        target.postMessage({
          type: 'search',
          id,
          dbName,
          workspaceId,
          query,
          changed,
        });
      });
    },
    /**
     * Deletes the index snapshot of store `dbName`, before a deletion of the
     * store. A running worker drops the index in memory and deletes the
     * snapshot, and the call resolves when it did.
     *
     * @param {string} dbName
     */
    async forgetStore(dbName) {
      if (worker) {
        const target = worker;
        const id = ++nextId;
        const deleted = await new Promise(resolve => {
          forgets.set(id, resolve);
          target.postMessage({ type: 'forget', id, dbName });
        });
        if (deleted) return;
      }
      const indexedDB = env.indexedDB;
      if (!indexedDB) return;
      // Without a search there is no cache, and nothing to create.
      const names = await indexedDB.databases?.();
      if (names && !names.some(({ name }) => name === SEARCH_CACHE_DB)) return;
      const cache = await openSearchCache(indexedDB);
      try {
        await deleteSearchSnapshot(cache, dbName);
      } finally {
        cache.close();
      }
    },
  };
}
