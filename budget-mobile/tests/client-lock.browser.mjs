// Real two-tab regression. Set PLAYWRIGHT_MODULE_PATH when playwright is bundled.
import assert from 'node:assert/strict';
import {pathToFileURL,fileURLToPath} from 'node:url';
import {resolve} from 'node:path';
import {mkdir,readFile} from 'node:fs/promises';
import {importRecoveryKey} from '../public/crypto.mjs';
import {readBackup} from '../public/backup.mjs';
import {createBrowserService} from './browser-fixture.mjs';
const {chromium}=await import(process.env.PLAYWRIGHT_MODULE_PATH?pathToFileURL(process.env.PLAYWRIGHT_MODULE_PATH).href:'playwright');
const repository=fileURLToPath(new URL('../../',import.meta.url)),fixture=resolve(repository,`target/client-writer-lock-${Date.now()}`);await mkdir(fixture,{recursive:true});const service=await createBrowserService({dataDir:fixture,publicDir:resolve(repository,'budget-mobile/public'),setupToken:'fixture-lock-token-not-real-123456'});const {origin}=service;let browser;
try{
 browser=await service.launch(chromium);const context=await browser.newContext(),a=await context.newPage();await a.goto(origin);await a.getByRole('tab',{name:'First setup'}).click();await a.locator('[name=setupToken]').fill('fixture-lock-token-not-real-123456');await a.locator('[name=username]').fill('lock-fixture-owner');await a.locator('[name=password]').fill('fixture-password-12345');await a.getByRole('button',{name:'Create owner account'}).click();await a.getByRole('button',{name:'Create household budget',exact:true}).click();await a.getByLabel('Household name').fill('Lock fixture');await a.getByLabel('Household passcode').fill('fixture passcode words');await a.getByLabel('Confirm passcode').fill('fixture passcode words');await a.getByRole('button',{name:'Create recovery key'}).click();const recovery=await a.locator('.key').innerText();await a.getByText('I saved the recovery key somewhere safe.').check();await a.getByRole('button',{name:'Create encrypted household'}).click();await a.getByRole('heading',{name:'Today',exact:true}).waitFor();for(let attempt=0;attempt<4;attempt++){await a.getByRole('button',{name:'Settings',exact:true}).click();const downloaded=a.waitForEvent('download',{timeout:5000});await a.getByRole('button',{name:'Export encrypted backup',exact:true}).click();const file=await downloaded;await file.saveAs(resolve(fixture,`backup-${attempt}.json`));const saved=JSON.parse(await readFile(resolve(fixture,`backup-${attempt}.json`),'utf8'));const decoded=await readBackup(saved,await importRecoveryKey(recovery),saved.budgetId);assert.equal(decoded.snapshot.id,saved.budgetId);await a.getByRole('button',{name:'Today',exact:true}).click()}
await a.evaluate(()=>navigator.serviceWorker.ready);await context.setOffline(true);
 await a.getByRole('button',{name:'Add entry',exact:true}).click();await a.locator('[name=amount]').fill('12.34');await a.locator('input[name=description]').fill('Offline tab A entry');await a.getByRole('button',{name:'Add entry on this device'}).click();await a.locator('.entry-title',{hasText:'Offline tab A entry'}).waitFor();
 const b=await context.newPage();await b.goto(origin);await b.getByRole('heading',{name:'Budget Calendar is open in another tab.'}).waitFor({timeout:5000});await b.evaluate(()=>dispatchEvent(new Event('offline')));await b.reload();await b.getByRole('heading',{name:'Budget Calendar is open in another tab.'}).waitFor({timeout:5000});
 const inspect=async()=>{
  const {openStorage}=await import('/storage.mjs'),store=await openStorage();
  const {id}=await store.get('last-user'),selected=await store.get('selection:'+id);
  const db=await new Promise((resolve,reject)=>{const r=indexedDB.open('budget-household-v1',1);r.onsuccess=()=>resolve(r.result);r.onerror=()=>reject(r.error)});
  const records=await new Promise(resolve=>{const r=db.transaction('records').objectStore('records').getAll();r.onsuccess=()=>resolve(r.result)});
  db.close();
  if(records.some(v=>v?.working||v?.pending||JSON.stringify(v).includes('Offline tab A entry')))throw Error('Unprotected cached changes');
  if(!records.some(v=>v?.ciphertext instanceof ArrayBuffer&&v.iv.length===12))throw Error('Missing encrypted cache');
  return (await store.get('state:'+id+':'+selected)).pending;
 };
 const durable=await a.evaluate(inspect);assert.equal(durable.length,1);const originalId=durable[0].operationId;
 await a.close();await b.getByRole('button',{name:'Retry opening this tab',exact:true}).click();await b.locator('.entry-title',{hasText:'Offline tab A entry'}).waitFor();const offlineStatus=await b.locator('.status').innerText();assert.match(offlineStatus,/Offline, changes saved on this phone/);assert.match(offlineStatus,/1 change waiting/);const pendingId=(await b.evaluate(inspect))[0]?.operationId;assert.equal(pendingId,originalId);await context.setOffline(false);await b.waitForFunction(()=>document.querySelector('.status strong')?.textContent==='Synced');
 const unsupported=await browser.newContext();await unsupported.addInitScript(()=>Object.defineProperty(navigator,'locks',{value:undefined}));const c=await unsupported.newPage();await c.goto(origin);await c.getByRole('heading',{name:'This browser cannot safely open the budget.'}).waitFor({timeout:5000});await c.evaluate(()=>dispatchEvent(new Event('offline')));await c.getByRole('heading',{name:'This browser cannot safely open the budget.'}).waitFor();assert.deepEqual(await c.evaluate(()=>indexedDB.databases()),[]);console.log('PASS: four actual encrypted backup downloads decrypt; tab B cannot overwrite offline tab A; pending survives B reload, lock transfers on A close, unsupported browsers fail before cache writes.');
}finally{await browser?.close();await service.close()}
