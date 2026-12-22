// A service that is reachable but failing (a proxy's 502 page) must not hide the budget saved on the phone, invite a
// second household, or be asked again every four seconds. Generated accounts, keys and budgets only, under target/.
import assert from 'node:assert/strict';
import {pathToFileURL,fileURLToPath} from 'node:url';
import {resolve} from 'node:path';
import {mkdir,readFile} from 'node:fs/promises';
import {createBrowserService} from './browser-fixture.mjs';
import {generateRecoveryKey,importRecoveryKey,sealSnapshot} from '../public/crypto.mjs';
import {loadEngine,householdToday} from '../public/engine.mjs';
const {chromium}=await import(process.env.PLAYWRIGHT_MODULE_PATH?pathToFileURL(process.env.PLAYWRIGHT_MODULE_PATH).href:'playwright');
const repository=fileURLToPath(new URL('../../',import.meta.url)),directory=resolve(repository,`target/client-outage-${Date.now()}`);
await mkdir(directory,{recursive:true});
const setup='fixture-outage-not-real-token-12345',password='fixture-outage-password-12345';
const service=await createBrowserService({dataDir:directory,publicDir:resolve(repository,'budget-mobile/public'),setupToken:setup},{native:true}),{origin}=service;
let browser;
async function request(path,body,token){const response=await fetch(service.nativeOrigin+'/api'+path,{method:body?'POST':'GET',headers:{'X-Budget-Client':'native',...(token?{Authorization:`Bearer ${token}`}:{}),...(body?{'Content-Type':'application/json'}:{})},body:body?JSON.stringify(body):undefined});const data=await response.json();assert.ok(response.ok,JSON.stringify(data));return data}
try{
 const owner=await request('/setup',{setupToken:setup,username:'outage-owner',password});
 const id=crypto.randomUUID(),recovery=generateRecoveryKey(),key=await importRecoveryKey(recovery),today=householdToday('America/Halifax');
 const wasm=await readFile(resolve(repository,'budget-mobile/public/budget_engine.wasm')),engine=await loadEngine(`data:application/wasm;base64,${wasm.toString('base64')}`);
 const first=engine({action:'new',id,name:'Outage fixture',timeZone:'America/Halifax',today});
 await request('/budgets',{id,name:'Outage fixture',payload:await sealSnapshot(first,key,id,1)},owner.token);
 browser=await service.launch(chromium);
 const context=await browser.newContext({viewport:{width:390,height:844}}),page=await context.newPage(),errors=[];
 page.on('pageerror',error=>errors.push(error.message));
 const home=page.locator('.brand strong',{hasText:'Outage fixture'});
 await page.goto(origin);await page.getByLabel('Username',{exact:true}).fill('outage-owner');await page.locator('input[name=password]').fill(password);await page.getByRole('button',{name:'Sign in',exact:false}).click();
 await page.getByRole('button',{name:'Use the recovery key instead'}).click();await page.getByLabel('Recovery key',{exact:true}).fill(recovery);await page.getByRole('button',{name:'Unlock budget',exact:true}).click();
 await home.waitFor();await page.waitForFunction(()=>document.querySelector('.status strong')?.textContent==='Synced',null,{timeout:20000});

 service.setOutage(502);
 await page.reload();await home.waitFor({timeout:20000});
 assert.equal(await page.getByRole('button',{name:'Create household budget'}).count(),0);
 await page.locator('.error-box',{hasText:'(502)'}).waitFor();
 console.log('PASS: with the service failing, the budget saved on the phone opens and the failure is explained.');

 // Eleven seconds of the four-second timer used to mean two or three more attempts. The waits are now 8 s, 16 s, 32 s, then 60 s.
 let asked=0;page.on('request',r=>{if(new URL(r.url()).pathname.startsWith('/api/budgets'))asked++});
 await page.waitForTimeout(11000);
 assert.ok(asked<=1,`a failing service is left alone between attempts (asked ${asked} times in 11 s)`);

 // An edit made meanwhile stays on the phone, and is sent once the service is back.
 await page.getByRole('button',{name:'Set today’s balance'}).click();await page.locator('#sheet input[name=amount]').fill('1234.50');await page.getByRole('button',{name:'Save on this device'}).click();
 await page.locator('.balance-amount',{hasText:'$1,234.50'}).waitFor();
 assert.ok(!(await page.locator('.balance-amount').innerText()).includes('CA$'),'dollars are shown as on Windows');
 service.setOutage(0);
 await page.getByRole('button',{name:'Retry',exact:true}).click();
 await page.waitForFunction(()=>document.querySelector('.status strong')?.textContent==='Synced',null,{timeout:20000});
 assert.equal((await request(`/budgets/${id}`,undefined,owner.token)).revision,2);
 assert.equal(await page.locator('.error-box').count(),0);
 assert.deepEqual(errors,[]);
 console.log('PASS: the timer waits longer after each failure, and Retry sends the saved edit as soon as the service is back.');
}finally{await browser?.close();await service.close()}
