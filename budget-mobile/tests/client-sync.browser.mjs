// Ways out of sync trouble: a service restored from a backup, an edit it refuses, a household it will not create,
// lost access, and an ended session. Generated accounts, keys and budgets only, under target/.
import assert from 'node:assert/strict';
import { DatabaseSync } from 'node:sqlite';
import { pathToFileURL, fileURLToPath } from 'node:url';
import { join, resolve } from 'node:path';
import { mkdir, readFile } from 'node:fs/promises';
import { createBrowserService } from './browser-fixture.mjs';
import { generateRecoveryKey, importRecoveryKey, sealSnapshot, openSnapshot } from '../public/crypto.mjs';
import { readBackup } from '../public/backup.mjs';
import { loadEngine, householdToday } from '../public/engine.mjs';
const { chromium } = await import(
  process.env.PLAYWRIGHT_MODULE_PATH ? pathToFileURL(process.env.PLAYWRIGHT_MODULE_PATH).href : 'playwright'
);
const repository = fileURLToPath(new URL('../../', import.meta.url)),
  directory = resolve(repository, `target/client-sync-${Date.now()}`);
await mkdir(directory, { recursive: true });
const setup = 'fixture-sync-not-real-token-12345678',
  password = 'fixture-sync-password-12345',
  changed = 'fixture-changed-password-12345';
const service = await createBrowserService(
  { dataDir: directory, publicDir: resolve(repository, 'budget-mobile/public'), setupToken: setup },
  { native: true }
);
const { origin } = service;
let browser;
async function call(path, body, token, method = body ? 'POST' : 'GET') {
  const response = await fetch(service.nativeOrigin + '/api' + path, {
    method,
    headers: {
      'X-Budget-Client': 'native',
      ...(token ? { Authorization: `Bearer ${token}` } : {}),
      ...(method === 'GET' ? {} : { 'Content-Type': 'application/json' })
    },
    body: method === 'GET' ? undefined : JSON.stringify(body || {})
  });
  return { status: response.status, data: await response.json() };
}
async function request(...args) {
  const { status, data } = await call(...args);
  assert.ok(status < 300, JSON.stringify(data));
  return data;
}
try {
  const owner = await request('/setup', { setupToken: setup, username: 'sync-owner', password });
  const aid = crypto.randomUUID(),
    bid = crypto.randomUUID(),
    recovery = { [aid]: generateRecoveryKey(), [bid]: generateRecoveryKey() },
    keys = { [aid]: await importRecoveryKey(recovery[aid]), [bid]: await importRecoveryKey(recovery[bid]) },
    today = householdToday('America/Halifax');
  const wasm = await readFile(resolve(repository, 'budget-mobile/public/budget_engine.wasm')),
    engine = await loadEngine(`data:application/wasm;base64,${wasm.toString('base64')}`);
  for (const [id, name] of [
    [aid, 'Alpha fixture'],
    [bid, 'Beta fixture']
  ]) {
    const snapshot = engine({ action: 'new', id, name, timeZone: 'America/Halifax', today });
    await request('/budgets', { id, name, payload: await sealSnapshot(snapshot, keys[id], id, 1) }, owner.token);
  }
  const held = async (id) => {
    const remote = await request(`/budgets/${id}`, undefined, owner.token);
    return { revision: remote.revision, snapshot: await openSnapshot(remote.payload, keys[id], id, remote.revision) };
  };
  const invitation = await request(`/budgets/${bid}/invites`, { recipient: 'sync-guest' }, owner.token),
    guest = await request('/invites/accept', { code: invitation.code, username: 'sync-guest', password });

  browser = await service.launch(chromium);
  const errors = [];
  async function device(username, household) {
    const context = await browser.newContext({ viewport: { width: 390, height: 844 }, acceptDownloads: true }),
      page = await context.newPage();
    page.on('pageerror', (error) => errors.push(error.message));
    await page.goto(origin);
    await page.getByLabel('Username', { exact: true }).fill(username);
    await page.locator('input[name=password]').fill(password);
    await page.getByRole('button', { name: 'Sign in', exact: false }).click();
    const picker = page.locator('#unlock-household');
    await page.getByRole('button', { name: 'Use the recovery key instead' }).waitFor();
    if (await picker.count()) await picker.selectOption(household);
    await page.getByRole('button', { name: 'Use the recovery key instead' }).click();
    if (await picker.count()) await picker.selectOption(household);
    await page.getByLabel('Recovery key', { exact: true }).fill(recovery[household]);
    await page.getByRole('button', { name: 'Unlock budget', exact: true }).click();
    await synced(page);
    return page;
  }
  const synced = (page) =>
    page.waitForFunction(() => document.querySelector('.status strong')?.textContent === 'Synced', null, {
      timeout: 25000
    });
  async function setBalance(page, amount) {
    await page.locator('[data-action=balance-today]').click();
    await page.locator('#sheet input[name=amount]').fill(amount);
    await page.getByRole('button', { name: 'Save on this device' }).click();
    await page.locator('#sheet').waitFor({ state: 'hidden' });
  }
  const page = await device('sync-owner', aid);
  page.on('dialog', (dialog) => dialog.accept());

  // The service loses its latest revision, as after restoring a backup.
  await setBalance(page, '1200');
  await synced(page);
  assert.equal((await held(aid)).revision, 2);
  const db = new DatabaseSync(join(directory, 'budget.sqlite'));
  db.exec('PRAGMA busy_timeout=5000');
  db.prepare('DELETE FROM operations WHERE budget_id=?').run(aid);
  db.prepare('DELETE FROM snapshots WHERE budget_id=? AND revision>1').run(aid);
  db.prepare('UPDATE budgets SET revision=1 WHERE id=?').run(aid);
  db.close();
  await page.locator('.warning-box', { hasText: 'went back to an earlier version' }).waitFor({ timeout: 25000 });
  await page.getByRole('button', { name: 'Review versions' }).click();
  assert.equal(await page.locator('#sheet').getByRole('button', { name: 'Reapply my edits' }).count(), 0);
  await page.getByRole('button', { name: 'Send this phone’s version to the household' }).click();
  await synced(page);
  let now = await held(aid);
  assert.equal(now.revision, 2);
  assert.equal(now.snapshot.adjustments.opt.at(-1).amount, 1200);
  console.log('PASS: after the service went back to a backup, the phone asks and can send its newer version.');

  // An edit the service refuses for good.
  await page.route('**/commits', (route) =>
    route.fulfill({
      status: 413,
      contentType: 'application/json',
      body: JSON.stringify({ error: { code: 'payload_too_large', message: 'Fixture refusal' } })
    })
  );
  await setBalance(page, '1300');
  await page.locator('.error-box', { hasText: 'Fixture refusal' }).waitFor();
  await page.getByRole('button', { name: 'Activity', exact: true }).click();
  await page.getByRole('button', { name: 'Discard unsent changes…' }).click();
  await page.locator('#sheet').getByRole('button', { name: 'Discard unsent changes', exact: true }).click();
  await page.unroute('**/commits');
  await synced(page);
  assert.equal(await page.locator('.error-box').count(), 0);
  assert.equal((await held(aid)).revision, 2);
  console.log('PASS: an edit the service refuses can be discarded, and sync goes on.');

  // Back moves between tabs instead of leaving the app.
  await page.goBack();
  await page.getByRole('heading', { name: 'Today', exact: true }).waitFor();
  await page.locator('.balance-amount', { hasText: '$1,200.00' }).waitFor();

  // Switching households with an edit waiting keeps it for that household.
  await page.route('**/commits', (route) => route.abort());
  await setBalance(page, '1400');
  await page.getByRole('button', { name: 'Settings', exact: true }).click();
  await page.locator('#budget-picker').selectOption(bid);
  await page.getByRole('button', { name: 'Use the recovery key instead' }).click();
  await page.getByLabel('Recovery key', { exact: true }).fill(recovery[bid]);
  await page.getByRole('button', { name: 'Unlock budget', exact: true }).click();
  await page.locator('.brand strong', { hasText: 'Beta fixture' }).waitFor();
  await page.unroute('**/commits');
  await page.getByRole('button', { name: 'Settings', exact: true }).click();
  await page.locator('#budget-picker').selectOption(aid);
  await page.locator('.brand strong', { hasText: 'Alpha fixture' }).waitFor();
  await synced(page);
  now = await held(aid);
  assert.deepEqual([now.revision, now.snapshot.adjustments.opt.at(-1).amount], [3, 1400]);
  console.log('PASS: Back stays in the app, and an unsent edit survives switching households.');

  // A creation the service refuses must not keep the other households closed.
  await page.evaluate(
    ([user, id]) =>
      new Promise((done, failed) => {
        const open = indexedDB.open('budget-household-v1', 1);
        open.onerror = () => failed(open.error);
        open.onsuccess = () => {
          const tx = open.result.transaction('records', 'readwrite');
          tx.objectStore('records').put({ id, name: 'x'.repeat(101), payload: {} }, `create-pending:${user}`);
          tx.oncomplete = () => done(open.result.close());
          tx.onerror = () => failed(tx.error);
        };
      }),
    [owner.user.id, crypto.randomUUID()]
  );
  await page.reload();
  await page.locator('.brand strong', { hasText: 'Alpha fixture' }).waitFor({ timeout: 20000 });
  await page.locator('#notice', { hasText: 'has not been created yet' }).waitFor();
  await synced(page);
  await page.getByRole('button', { name: 'Settings', exact: true }).click();
  await page.locator('[data-action=create]').click();
  await page.getByRole('heading', { name: 'Finish the last household first' }).waitFor();
  await page.getByRole('button', { name: 'Drop it' }).click();
  await page.locator('[data-action=create]').click();
  const zones = page.locator('#sheet select[name=timeZone] option');
  await page.getByRole('heading', { name: 'Start your household' }).waitFor();
  assert.ok((await zones.allTextContents()).includes('America/Halifax'));
  await page.locator('#sheet').getByRole('button', { name: 'Close dialog' }).click();
  console.log('PASS: a refused creation leaves the other households open, and can be dropped.');
  assert.deepEqual(errors, []);

  // The guest edits offline, loses access, and can still take the work out.
  const other = await device('sync-guest', bid);
  other.on('dialog', (dialog) => dialog.accept());
  await other.route('**/commits', (route) => route.abort());
  await setBalance(other, '77');
  await request(`/budgets/${bid}/members/${guest.user.id}`, {}, owner.token, 'DELETE');
  await other.unroute('**/commits');
  await other.reload();
  const left = other.locator('.warning-box', { hasText: 'Unsent work for Beta fixture' });
  await left.waitFor({ timeout: 25000 });
  const download = other.waitForEvent('download');
  await left.getByRole('button', { name: 'Export encrypted backup' }).click();
  const file = JSON.parse(await readFile(await (await download).path(), 'utf8'));
  assert.equal((await readBackup(file, keys[bid], bid)).snapshot.adjustments.opt.at(-1).amount, 77);
  await left.getByRole('button', { name: 'Remove from this phone' }).click();
  await left.waitFor({ state: 'detached' });
  console.log('PASS: work left behind by lost access can be exported and then removed.');

  // Changing the password signs the other devices out and says so there.
  await page.getByRole('button', { name: 'Settings', exact: true }).click();
  await page.getByRole('button', { name: 'Change password' }).click();
  await page.locator('#sheet input[name=current]').fill('not the current password');
  await page.locator('#sheet input[name=password]').fill(changed);
  await page.locator('#sheet input[name=confirm]').fill(changed);
  await page.locator('#sheet').getByRole('button', { name: 'Change password' }).click();
  await page.locator('#sheet .form-error', { hasText: /current password/i }).waitFor();
  await page.locator('#sheet input[name=current]').fill(password);
  await page.locator('#sheet').getByRole('button', { name: 'Change password' }).click();
  await page.locator('#sheet').waitFor({ state: 'hidden' });
  assert.equal((await call('/budgets', undefined, owner.token)).status, 401, 'the other session ended');
  assert.equal((await call('/login', { username: 'sync-owner', password })).status, 401);
  assert.equal((await call('/login', { username: 'sync-owner', password: changed })).status, 200);
  await page.getByRole('button', { name: 'Sync now' }).click();
  await synced(page);
  console.log('PASS: the password can be changed on the phone, which stays signed in.');
  assert.deepEqual(errors, []);
} finally {
  await browser?.close();
  await service.close();
}
