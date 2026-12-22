import { openSnapshot } from './crypto.mjs';

// A device can work offline with its non-extractable household key. Protect the whole
// queue (including undo, conflicts and request receipts), not just the latest snapshot.
const encoder = new TextEncoder();
const decoder = new TextDecoder('utf-8', { fatal: true });
const format = 'budget-device-state-v1';
const isState = (name) => typeof name === 'string' && name.startsWith('state:');
const keyName = (name) => 'key:' + name.slice('state:'.length);
const params = (name, iv) => ({
  name: 'AES-GCM',
  iv,
  additionalData: encoder.encode(format + ':' + name),
  tagLength: 128
});
const unavailable = () =>
  Error(
    'This phone could not unlock its saved edits. Your local copy was left untouched. Check the household key before trying again.'
  );

function checkState(name, value) {
  const id = name.split(':')[2];
  if (
    !id ||
    value?.working?.id !== id ||
    value.baseline?.id !== id ||
    !Number.isSafeInteger(value.revision) ||
    value.revision < 1 ||
    !Array.isArray(value.pending) ||
    (value.undo !== undefined && !Array.isArray(value.undo))
  )
    throw unavailable();
  const seen = new Set();
  for (const [index, edit] of value.pending.entries()) {
    if (
      edit?.snapshot?.id !== id ||
      typeof edit.operationId !== 'string' ||
      !edit.operationId ||
      seen.has(edit.operationId) ||
      !Array.isArray(edit.commands)
    )
      throw unavailable();
    seen.add(edit.operationId);
    if (
      edit.request &&
      (index !== 0 ||
        edit.request.operationId !== edit.operationId ||
        edit.request.expectedRevision !== value.revision ||
        !edit.request.payload)
    )
      throw unavailable();
  }
  const remote = value.conflict;
  if (
    remote &&
    ((!value.pending.length && !remote.rewound) ||
      remote.snapshot?.id !== id ||
      !Number.isSafeInteger(remote.revision) ||
      (remote.revision <= value.revision && !remote.rewound))
  )
    throw unavailable();
  const newest = value.pending.at(-1)?.snapshot ?? value.baseline;
  if (value.working !== newest && JSON.stringify(value.working) !== JSON.stringify(newest))
    throw unavailable();
  return value;
}

// A prepared POST may outlive a tab or a lost network reply. Verify it before
// any retry, including migration from a queue written by an older app.
async function verifyPrepared(value, key) {
  const first = value.pending[0];
  if (first?.request) {
    const decoded = await openSnapshot(first.request.payload, key, first.snapshot.id, value.revision + 1);
    if (JSON.stringify(decoded) !== JSON.stringify(first.snapshot)) throw unavailable();
  }
  return value;
}

export async function openStorage() {
  const db = await new Promise((resolve, reject) => {
    const r = indexedDB.open('budget-household-v1', 1);
    r.onupgradeneeded = () => r.result.createObjectStore('records');
    r.onsuccess = () => resolve(r.result);
    r.onerror = () => reject(r.error);
  });
  function transact(mode, action) {
    return new Promise((resolve, reject) => {
      // Strict: an edit reported as saved is on the storage itself, also if the battery runs out now.
      const tx = db.transaction('records', mode, { durability: 'strict' });
      let value;
      const request = action(tx.objectStore('records'));
      request.onsuccess = () => {
        value = request.result;
      };
      tx.oncomplete = () => resolve(value);
      tx.onabort = tx.onerror = () => reject(tx.error || Error('Device storage could not save your change.'));
    });
  }
  const read = (name) => transact('readonly', (s) => s.get(name));
  const write = (name, value) => transact('readwrite', (s) => s.put(value, name));
  async function put(name, value) {
    if (!isState(name)) return write(name, value);
    const key = await read(keyName(name));
    if (!key) throw unavailable();
    const bytes = encoder.encode(JSON.stringify(checkState(name, value)));
    try {
      const iv = crypto.getRandomValues(new Uint8Array(12));
      const ciphertext = await crypto.subtle.encrypt(params(name, iv), key, bytes);
      await write(name, { format, iv, ciphertext });
    } finally {
      bytes.fill(0);
    }
  }
  async function decodeRecord(name, record, key) {
    if (!key) throw unavailable();
    let bytes;
    try {
      if (record?.format !== format) return await verifyPrepared(checkState(name, record), key);
      bytes = new Uint8Array(await crypto.subtle.decrypt(params(name, record.iv), key, record.ciphertext));
      const state = checkState(name, JSON.parse(decoder.decode(bytes)));
      return await verifyPrepared(state, key);
    } catch {
      throw unavailable();
    } finally {
      bytes?.fill(0);
    }
  }
  async function get(name) {
    const record = await read(name);
    if (!isState(name) || record === undefined) return record;
    const value = await decodeRecord(name, record, await read(keyName(name)));
    if (record?.format !== format) await put(name, value);
    return value;
  }
  // A key from a successful online unlock must also be able to read this
  // device's existing offline queue before it can replace a saved key.
  async function rememberKey(account, id, key) {
    const name = 'state:' + account + ':' + id;
    const record = await read(name);
    if (record !== undefined) await decodeRecord(name, record, key);
    await write(keyName(name), key);
  }
  // Only the tab holding the writer lock runs migration. A missing key for one account
  // must not prevent another account opening. Retry on access after a verified unlock.
  async function protectExisting() {
    const names = await transact('readonly', (s) => s.getAllKeys());
    let deferred = 0;
    for (const name of names.filter(isState)) {
      const record = await read(name);
      if (record?.format === format) continue;
      try {
        await get(name);
      } catch {
        deferred++;
      }
    }
    return deferred;
  }
  return {
    get,
    put,
    rememberKey,
    protectExisting,
    // The households this account has saved work for, whether or not it can still open them.
    savedFor: async (account) =>
      (await transact('readonly', (s) => s.getAllKeys()))
        .filter((name) => isState(name) && name.startsWith(`state:${account}:`))
        .map((name) => name.split(':')[2]),
    remove: (name) => transact('readwrite', (s) => s.delete(name))
  };
}
