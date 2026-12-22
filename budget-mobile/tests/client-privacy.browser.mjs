// Only generated households and downloads inside target/. Use the real HTTPS
// service, browser storage, WASM and downloaded file, including the failure paths.
import assert from 'node:assert/strict';
import { mkdir, readFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { createBrowserService } from './browser-fixture.mjs';
import { loadEngine, offsetDate } from '../public/engine.mjs';

const { chromium } = await import(
  process.env.PLAYWRIGHT_MODULE_PATH ? pathToFileURL(process.env.PLAYWRIGHT_MODULE_PATH).href : 'playwright'
);
const root = resolve(import.meta.dirname, '../..'),
  dir = resolve(root, 'target', 'client-privacy-' + Date.now());
const publicDir = resolve(root, 'budget-mobile/public'),
  setupToken = 'privacy-fixture-token-local-12345678';
await mkdir(dir, { recursive: true });
const service = await createBrowserService({ dataDir: dir, publicDir, setupToken });
const secret = 'private fixture words',
  replacement = 'fresh replacement fixture words';
const fileSecret = 'fixture download words',
  description = 'Fixture subscription <example> & tea';
let browser;
try {
  browser = await service.launch(chromium);
  const context = await browser.newContext({ viewport: { width: 360, height: 740 }, acceptDownloads: true });
  const page = await context.newPage(),
    errors = [],
    writes = [];
  page.setDefaultTimeout(12000);
  page.on('pageerror', (e) => errors.push(e.message));
  page.on('request', (req) => {
    if (req.url().startsWith(service.origin + '/api/budgets') && req.postData()) writes.push(req.postData());
  });
  const button = (name) => page.getByRole('button', { name, exact: true });
  const click = (name) => button(name).click();
  const input = (name) => page.locator('form [name="' + name + '"]');
  const close = async () => {
    await click('Close dialog');
    await page.locator('#sheet:empty').waitFor({ state: 'attached' });
  };
  const submit = () => page.locator('#sheet [type=submit]').click();
  const done = () => page.locator('#sheet').waitFor({ state: 'hidden' });
  await page.goto(service.origin);
  await page.getByRole('tab', { name: 'First setup' }).click();
  await input('setupToken').fill(setupToken);
  await input('username').fill('privacy-fixture');
  await input('password').fill('fixture-account-password');
  await click('Create owner account');
  await click('Create household budget');
  await input('name').fill('Privacy fixture');
  await input('passcode').fill(secret);
  await input('confirm').fill(secret);
  await click('Create recovery key');
  const recovery = await page.locator('#sheet .key').innerText();
  await input('saved').check();
  await click('Create encrypted household');
  await click('Add entry');
  await input('amount').fill('9.95');
  await input('description').fill(description);
  await page.keyboard.press('Escape');
  await page.getByRole('button', { name: 'Keep editing' }).waitFor();
  assert.equal(await page.evaluate(() => document.activeElement.textContent), 'Keep editing');
  await page.keyboard.press('Escape');
  assert.equal(await input('description').inputValue(), description);
  assert.equal(await input('amount').inputValue(), '9.95');
  await submit();
  await page.locator('.entry-title', { hasText: description }).waitFor();
  await page.waitForFunction(() => document.querySelector('.status strong')?.textContent === 'Synced');
  assert.equal(await page.locator('example').count(), 0, 'description stays plain text');
  await click('Calendar');
  const selected = page.locator('.day.selected');
  const today = Number(await selected.getAttribute('data-date'));
  await selected.focus();
  await page.keyboard.press('ArrowRight');
  assert.equal(Number(await selected.getAttribute('data-date')), offsetDate(today, 1));
  assert.equal(await selected.evaluate((el) => el === document.activeElement), true);
  assert.equal(await page.locator('.day[tabindex="0"]').count(), 1);
  await click('Jump to today');
  assert.equal(Number(await selected.getAttribute('data-date')), today);
  await click('Settings');
  await click('Export budget file (.bgt)');
  assert.equal(await input('protect').isChecked(), true);
  await input('password').fill(fileSecret);
  await input('confirm').fill('mismatch fixture');
  await submit();
  await page.locator('.form-error', { hasText: 'do not match' }).waitFor();
  await input('confirm').fill(fileSecret);
  const [download] = await Promise.all([page.waitForEvent('download'), submit()]);
  const path = resolve(dir, 'generated-export.bgt');
  await download.saveAs(path);
  const text = await readFile(path, 'utf8');
  assert.ok(text.startsWith('#db*sealed'));
  assert.equal(text.includes('Fixture subscription'), false);
  const wasm = await readFile(resolve(publicDir, 'budget_engine.wasm'));
  const engine = await loadEngine('data:application/wasm;base64,' + wasm.toString('base64'));
  const read = (password) =>
    engine({
      action: 'import',
      text,
      password,
      today,
      id: 'privacy-fixture',
      name: 'Restored',
      timeZone: 'America/Halifax'
    });
  assert.throws(() => read('wrong fixture password'));
  assert.equal(read(fileSecret).payments[0].payment.description, description);
  await page.reload();
  await click('Settings');
  await click('Change household passcode');
  await input('current').fill('incorrect fixture words');
  await submit();
  await page.locator('#sheet .form-error:not(:empty)').waitFor();
  await input('current').fill(secret);
  await submit();
  await input('passcode').fill(replacement);
  await input('confirm').fill(replacement);
  await submit();
  await done();
  await click('Show recovery key');
  await input('current').fill(replacement);
  await submit();
  assert.equal(await page.locator('#sheet .key').innerText(), recovery);
  await close();
  assert.equal((await page.locator('body').innerText()).includes(recovery), false);
  await click('Remove household passcode');
  await input('current').fill(replacement);
  await submit();
  await page.locator('#sheet .form-error:not(:empty)').waitFor();
  await input('current').fill(recovery);
  await submit();
  await done();
  await button('Set household passcode').waitFor();
  assert.ok(writes.length >= 4);
  for (const value of [secret, replacement, recovery, fileSecret, 'Fixture subscription']) {
    assert.equal(
      writes.some((body) => body.includes(value)),
      false,
      'household requests exclude plaintext and unlock secrets'
    );
  }
  const migration = await page.evaluate(async () => {
    const { openStorage } = await import('/storage.mjs');
    const store = await openStorage(),
      { id: account } = await store.get('last-user'),
      id = await store.get('selection:' + account);
    const name = 'state:' + account + ':' + id,
      legacy = 'state:older-fixture:' + id,
      missing = 'state:no-key:' + id;
    const key = await store.get('key:' + account + ':' + id),
      state = await store.get(name);
    const db = await new Promise((resolve, reject) => {
      const r = indexedDB.open('budget-household-v1', 1);
      r.onsuccess = () => resolve(r.result);
      r.onerror = () => reject(r.error);
    });
    const raw = (key, value) =>
      new Promise((resolve, reject) => {
        const tx = db.transaction('records', 'readwrite'),
          records = tx.objectStore('records');
        const request = value === undefined ? records.get(key) : records.put(value, key);
        tx.oncomplete = () => resolve(request.result);
        tx.onabort = () => reject(tx.error);
      });
    const rejected = async (fn) => {
      try {
        await fn();
        return false;
      } catch {
        return true;
      }
    };
    state.pending = [
      { operationId: 'migration-fixture', snapshot: state.working, summary: 'Offline fixture', commands: [] }
    ];
    await raw(legacy, state);
    await raw(missing, state);
    await store.put('key:older-fixture:' + id, key);
    const deferred = await store.protectExisting();
    const sealed = await raw(legacy),
      read = await store.get(legacy);
    const canRetry = (await raw(missing)).pending[0].operationId === read.pending[0].operationId;
    await store.put('key:no-key:' + id, key);
    const retried = await store.protectExisting();
    const other = await raw(missing);
    await raw(missing, sealed);
    const accountBound = await rejected(() => store.get(missing));
    const damaged = structuredClone(other);
    new Uint8Array(damaged.ciphertext)[0] ^= 1;
    await raw(missing, damaged);
    const detectsCorruption = await rejected(() => store.get(missing));
    await raw(missing, other);
    const original = IDBObjectStore.prototype.put;
    try {
      IDBObjectStore.prototype.put = function (value, key) {
        const request = original.apply(this, arguments);
        if (key === legacy) this.transaction.abort();
        return request;
      };
      if (!(await rejected(() => store.put(legacy, { ...state, pending: [] }))))
        throw Error('An aborted write returned success');
    } finally {
      IDBObjectStore.prototype.put = original;
    }
    const { generateRecoveryKey, importRecoveryKey, sealSnapshot } = await import('/crypto.mjs');
    const wrong = await importRecoveryKey(generateRecoveryKey());
    const keyPreserved = await rejected(() => store.rememberKey('older-fixture', id, wrong));
    const malformed = structuredClone(state);
    malformed.working = { ...state.working, notes: 'untracked change' };
    const workingMismatch = await rejected(() => store.put(legacy, malformed));
    const prepared = structuredClone(state);
    const pending = prepared.pending[0];
    pending.request = {
      operationId: pending.operationId,
      expectedRevision: state.revision,
      payload: await sealSnapshot({ ...pending.snapshot, notes: 'different' }, key, id, state.revision + 1)
    };
    await raw(missing, prepared);
    const bodyMismatch = await rejected(() => store.get(missing));
    const retained = Boolean((await raw(missing)).pending?.length);
    pending.request.payload = await sealSnapshot(pending.snapshot, key, id, state.revision + 1);
    await raw(missing, prepared);
    const correct =
      (await store.get(missing)).pending[0].request.payload.data === pending.request.payload.data;
    const previous = (await store.get(legacy)).pending[0].operationId;
    db.close();
    return {
      deferred,
      retried,
      canRetry,
      accountBound,
      detectsCorruption,
      previous,
      keyPreserved,
      workingMismatch,
      bodyMismatch,
      retained,
      correct,
      sealed: sealed.ciphertext instanceof ArrayBuffer && !sealed.working && sealed.iv.length === 12,
      unique: String(sealed.iv) !== String(other.iv),
      extractable: key.extractable
    };
  });
  assert.deepEqual(migration, {
    deferred: 1,
    retried: 0,
    canRetry: true,
    accountBound: true,
    detectsCorruption: true,
    previous: 'migration-fixture',
    keyPreserved: true,
    workingMismatch: true,
    bodyMismatch: true,
    retained: true,
    correct: true,
    sealed: true,
    unique: true,
    extractable: false
  });
  assert.deepEqual(errors, []);
  console.log(
    'PASS: protected export round-trips, passcode changes prove access, cached queue upgrades safely, corruption and cross-account copies fail, aborted writes keep pending work.'
  );
} finally {
  await browser?.close();
  await service.close();
}
