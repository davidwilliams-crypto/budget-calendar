// History review never turns a member's snapshot into markup, and refuses one the engine cannot read.
// Uses only generated accounts and budgets under target/.
import assert from 'node:assert/strict';
import {pathToFileURL,fileURLToPath} from 'node:url';
import {resolve} from 'node:path';
import {mkdir,readFile} from 'node:fs/promises';
import {createBrowserService} from './browser-fixture.mjs';
import {generateRecoveryKey,importRecoveryKey,sealSnapshot} from '../public/crypto.mjs';
import {loadEngine,householdToday} from '../public/engine.mjs';
const {chromium}=await import(process.env.PLAYWRIGHT_MODULE_PATH?pathToFileURL(process.env.PLAYWRIGHT_MODULE_PATH).href:'playwright');
const repository=fileURLToPath(new URL('../../',import.meta.url)),directory=resolve(repository,`target/client-history-${Date.now()}`);
await mkdir(directory,{recursive:true});
const setup='fixture-history-not-real-token-123456',password='fixture-history-password-12345';
const service=await createBrowserService({dataDir:directory,publicDir:resolve(repository,'budget-mobile/public'),setupToken:setup},{native:true}),{origin}=service;
let browser;
async function request(path,body,token){const response=await fetch(service.nativeOrigin+'/api'+path,{method:body?'POST':'GET',headers:{'X-Budget-Client':'native',...(token?{Authorization:`Bearer ${token}`}:{}),...(body?{'Content-Type':'application/json'}:{})},body:body?JSON.stringify(body):undefined});const data=await response.json();assert.ok(response.ok,JSON.stringify(data));return data}
const synced=page=>page.waitForFunction(()=>document.querySelector('.status strong')?.textContent==='Synced');
try{
 const owner=await request('/setup',{setupToken:setup,username:'history-owner',password});
 const id=crypto.randomUUID(),recovery=generateRecoveryKey(),key=await importRecoveryKey(recovery),today=householdToday('America/Halifax');
 const wasm=await readFile(resolve(repository,'budget-mobile/public/budget_engine.wasm')),engine=await loadEngine(`data:application/wasm;base64,${wasm.toString('base64')}`);
 const snapshot=engine({action:'new',id,name:'History fixture',timeZone:'America/Halifax',today});
 await request('/budgets',{id,name:'History fixture',payload:await sealSnapshot(snapshot,key,id,1)},owner.token);
 // A member holding the key commits a snapshot whose fields are markup, then a valid one on top.
 const hostile={...snapshot,payments:{length:'<b id="injected-by-history">fixture</b>'}};
 await request(`/budgets/${id}/commits`,{operationId:'fixture-hostile-history',expectedRevision:1,payload:await sealSnapshot(hostile,key,id,2),summary:'Updated budget'},owner.token);
 await request(`/budgets/${id}/commits`,{operationId:'fixture-valid-after-hostile',expectedRevision:2,payload:await sealSnapshot(snapshot,key,id,3),summary:'Updated budget'},owner.token);
 browser=await service.launch(chromium);
 const page=await browser.newPage({viewport:{width:390,height:844}}),errors=[];page.on('pageerror',error=>errors.push(error.message));
 await page.goto(origin);await page.getByLabel('Username',{exact:true}).fill('history-owner');await page.locator('input[name=password]').fill(password);await page.getByRole('button',{name:'Sign in',exact:false}).click();
 await page.getByRole('button',{name:'Use the recovery key instead'}).click();await page.getByLabel('Recovery key',{exact:true}).fill(recovery);await page.getByRole('button',{name:'Unlock budget',exact:true}).click();
 await page.locator('.brand strong',{hasText:'History fixture'}).waitFor();await synced(page);
 await page.getByRole('button',{name:'Activity',exact:true}).click();
 await page.locator('[data-action="history-review"][data-revision="2"]').click();
 await page.waitForFunction(()=>document.querySelector('#notice').classList.contains('visible'));
 assert.equal(await page.locator('dialog[open]').count(),0,'an unreadable snapshot cannot be offered for restore');
 assert.equal(await page.locator('#injected-by-history').count(),0,'decrypted snapshot fields must never become markup');
 await page.locator('[data-action="history-review"][data-revision="1"]').click();
 await page.getByRole('heading',{name:'Snapshot · revision 1'}).waitFor();
 assert.match(await page.locator('#sheet .lead').innerText(),/0 entries\./);
 assert.deepEqual(errors,[]);console.log('PASS: a malformed retained snapshot is refused as text; a valid one opens for review.');
}finally{await browser?.close();await service.close()}
