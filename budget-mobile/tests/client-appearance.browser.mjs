// Every screen stays readable in the phone's light and dark appearance: text meets WCAG AA (4.5:1) against what is
// painted behind it. Generated accounts, keys and budgets only, under target/.
import assert from 'node:assert/strict';
import {pathToFileURL,fileURLToPath} from 'node:url';
import {resolve} from 'node:path';
import {mkdir,readFile} from 'node:fs/promises';
import {createBrowserService} from './browser-fixture.mjs';
import {generateRecoveryKey,importRecoveryKey,sealSnapshot} from '../public/crypto.mjs';
import {loadEngine,householdToday,offsetDate} from '../public/engine.mjs';
const {chromium}=await import(process.env.PLAYWRIGHT_MODULE_PATH?pathToFileURL(process.env.PLAYWRIGHT_MODULE_PATH).href:'playwright');
const repository=fileURLToPath(new URL('../../',import.meta.url)),directory=resolve(repository,`target/client-appearance-${Date.now()}`);
await mkdir(directory,{recursive:true});
const setup='fixture-appearance-not-real-token-1',password='fixture-appearance-password-1';
const service=await createBrowserService({dataDir:directory,publicDir:resolve(repository,'budget-mobile/public'),setupToken:setup},{native:true}),{origin}=service;
let browser;
async function request(path,body,token){const response=await fetch(service.nativeOrigin+'/api'+path,{method:body?'POST':'GET',headers:{'X-Budget-Client':'native',...(token?{Authorization:`Bearer ${token}`}:{}),...(body?{'Content-Type':'application/json'}:{})},body:body?JSON.stringify(body):undefined});const data=await response.json();assert.ok(response.ok,JSON.stringify(data));return data}
// Returns how many texts were measured and which of them are too faint. Text over a gradient is skipped.
const measure=()=>{
 const parse=c=>{const m=c.match(/[\d.]+/g).map(Number);return {r:m[0],g:m[1],b:m[2],a:m[3]??1}};
 const over=(f,b)=>({r:f.r*f.a+b.r*(1-f.a),g:f.g*f.a+b.g*(1-f.a),b:f.b*f.a+b.b*(1-f.a),a:1});
 const light=c=>{const f=v=>{v/=255;return v<=.03928?v/12.92:((v+.055)/1.055)**2.4};return .2126*f(c.r)+.7152*f(c.g)+.0722*f(c.b)};
 const faint=new Set();let measured=0;
 for(const e of (document.querySelector('dialog[open]')||document.body).querySelectorAll('*')){
  const style=getComputedStyle(e);
  if((!e.offsetParent&&style.position!=='fixed')||e.closest(':disabled'))continue;
  if(![...e.childNodes].some(n=>n.nodeType===3&&n.textContent.trim())&&!['INPUT','SELECT','TEXTAREA'].includes(e.tagName))continue;
  const layers=[];let node=e,gradient=false;
  while(node){const s=getComputedStyle(node);if(s.backgroundImage!=='none'){gradient=true;break}const b=parse(s.backgroundColor);layers.push(b);if(b.a===1)break;node=node.parentElement}
  if(gradient)continue;
  let back=node?{r:0,g:0,b:0,a:1}:parse(getComputedStyle(document.documentElement).backgroundColor);
  for(const layer of layers.reverse())back=over(layer,back);
  const a=light(over(parse(style.color),back)),b=light(back),ratio=(Math.max(a,b)+.05)/(Math.min(a,b)+.05);measured++;
  if(ratio<4.5)faint.add(`${ratio.toFixed(2)} ${e.tagName}.${e.className} "${(e.textContent||e.value||'').trim().slice(0,40)}"`);
 }
 return {measured,faint:[...faint]};
};
// The water is a drawing, which the measure above cannot see: check it lies behind its own week only, and that the
// day numbers stay readable where it covers them.
const watered=async(page,scheme)=>{
 const {bands,faint}=await page.evaluate(()=>{
  const box=e=>e.getBoundingClientRect(),days=[...document.querySelectorAll('.day')],weeks=[...document.querySelectorAll('.week')];
  const rows=[...new Set(days.map(d=>Math.round(box(d).top)))];
  const bands=weeks.map((w,i)=>{const day=days.find(d=>Math.round(box(d).top)===rows[i]);return Math.abs(box(w).top-box(day).top)<1&&Math.abs(box(w).height-box(day).height)<1&&box(w.querySelector('path')).bottom>box(w).bottom-2});
  const rgb=c=>c.match(/[\d.]+/g).slice(0,3).map(Number),light=c=>{const [r,g,b]=rgb(c).map(v=>{v/=255;return v<=.03928?v/12.92:((v+.055)/1.055)**2.4});return .2126*r+.7152*g+.0722*b};
  const water=light(getComputedStyle(document.querySelector('.week path')).fill);
  const faint=days.filter(d=>!d.matches('.selected,.negative,.today')).map(d=>{const ink=light(getComputedStyle(d).color);return (Math.max(ink,water)+.05)/(Math.min(ink,water)+.05)}).filter(r=>r<4.5);
  return {bands,rows:rows.length,faint};
 });
 assert.ok(bands.length>=4&&bands.every(Boolean),`${scheme} calendar: each week holds its own water, got ${bands}`);
 assert.deepEqual(faint,[],`${scheme} calendar: numbers over the water`);
};
// A finger on the water reads another day; lifting it returns to today.
const scrubbed=async page=>{
 const amount=page.locator('#tide-amount'),label=page.locator('#tide-label'),before=await amount.innerText();
 assert.equal(await label.innerText(),'Closing balance today');
 const box=await page.locator('#tide').boundingBox();
 await page.mouse.move(box.x+box.width*.27,box.y+box.height/2);
 assert.match(await label.innerText(),/^Closing balance (?!today).*\d/);assert.notEqual(await amount.innerText(),before,'another day has another balance');
 await page.mouse.move(box.x+box.width/2,box.y-200);
 assert.equal(await label.innerText(),'Closing balance today');assert.equal(await amount.innerText(),before);
};
try{
 const owner=await request('/setup',{setupToken:setup,username:'appearance-owner',password});
 const id=crypto.randomUUID(),recovery=generateRecoveryKey(),key=await importRecoveryKey(recovery),today=householdToday('America/Halifax');
 const wasm=await readFile(resolve(repository,'budget-mobile/public/budget_engine.wasm')),engine=await loadEngine(`data:application/wasm;base64,${wasm.toString('base64')}`);
 let snapshot=engine({action:'new',id,name:'Appearance fixture',timeZone:'America/Halifax',today});
 const apply=command=>{snapshot=engine({action:'apply',snapshot,today,operationId:crypto.randomUUID(),command})};
 apply({type:'balance',date:today,amount:3120.45});
 for(const [description,amount,after,flag_value] of [['Fixture rent',-1785,1,'^'],['Fixture salary',2450,2,';'],['Fixture power',-186.4,3,'#']])
  apply({type:'put_payment',payment:{description,amount,start_date:offsetDate(today,after),end_date:offsetDate(today,after),freq_type:'m',frequency:1,n_pays:1,flags:16,flag_value,category:'Fixture',loan_amount:0,grace_period_days:0,disabled:false}});
 await request('/budgets',{id,name:'Appearance fixture',payload:await sealSnapshot(snapshot,key,id,1)},owner.token);
 browser=await service.launch(chromium);
 await Promise.all(['light','dark'].map(async colorScheme=>{
  const context=await browser.newContext({viewport:{width:390,height:844},colorScheme}),page=await context.newPage(),errors=[];
  page.on('pageerror',error=>errors.push(error.message));
  const readable=async screen=>{const {measured,faint}=await page.evaluate(measure);assert.ok(measured>4,`${colorScheme} ${screen}: only ${measured} texts measured`);assert.deepEqual(faint,[],`${colorScheme} ${screen}`)};
  await page.goto(origin);await page.locator('#auth-form').waitFor();
  const shown=await page.evaluate(()=>getComputedStyle(document.documentElement).backgroundColor);
  assert.equal(shown==='rgb(230, 238, 241)',colorScheme==='light','the page follows the phone\'s appearance');
  await readable('sign-in');
  await page.getByLabel('Username',{exact:true}).fill('appearance-owner');await page.locator('input[name=password]').fill(password);await page.getByRole('button',{name:'Sign in',exact:false}).click();
  await page.getByRole('button',{name:'Use the recovery key instead'}).click();await readable('unlock');
  await page.getByLabel('Recovery key',{exact:true}).fill(recovery);await page.getByRole('button',{name:'Unlock budget',exact:true}).click();
  await page.getByRole('heading',{name:'Today',exact:true}).waitFor();
  assert.ok(await page.evaluate(()=>document.querySelector('#tide').getAnimations({subtree:true}).length>0),'the water rises when the app opens');
  await readable('Today');
  await scrubbed(page);
  for(const name of ['Calendar','Activity','Settings']){await page.locator('.nav-item',{hasText:name}).click();await page.locator('.nav-item.active',{hasText:name}).waitFor();await readable(name);if(name==='Calendar')await watered(page,colorScheme)}
  await page.waitForTimeout(1300);await page.locator('.nav-item',{hasText:'Today'}).click();assert.equal(await page.evaluate(()=>document.querySelector('#tide').getAnimations({subtree:true}).length),0,'and only then');
  await page.locator('[data-action=entry]').first().click();await readable('entry');
  await page.getByRole('button',{name:'Edit entry'}).click();await readable('editor');
  await page.locator('#sheet input[name=amount]').fill('9');await page.getByRole('button',{name:'Close dialog'}).click();await readable('discard question');
  await page.getByRole('button',{name:'Discard draft'}).click();
  assert.deepEqual(errors,[]);await context.close();
 }));
 console.log('PASS: every main screen and dialog is readable in the light and the dark appearance.');
}finally{await browser?.close();await service.close()}
