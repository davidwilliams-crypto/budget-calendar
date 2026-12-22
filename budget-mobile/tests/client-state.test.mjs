import test from 'node:test';
import assert from 'node:assert/strict';
import {SyncState,compareSnapshots} from '../public/state.mjs';
const base={schemaVersion:1,payments:[{id:'a',amount:10},{id:'b',amount:20}]};
const remote=(revision,snapshot)=>({revision,snapshot,updatedAt:'2026-10-29T12:00:00Z'});
function durable(){let data; return {save:async value=>{data=structuredClone(value)},load:()=>structuredClone(data)}}
test('review names additions, removals, dated changes and different edits to the same payment',()=>{
 const original={name:'Household',notes:'',payments:[
  {id:'a',payment:{id:1,description:'Rent',amount:-950}},
  {id:'b',payment:{id:2,description:'Bus',amount:-25}}
 ],adjustments:{opt:[{date:20261201,amount:2400}],note:[]}};
 const mine=structuredClone(original),theirs=structuredClone(original);
 mine.notes=theirs.notes='Both wrote this';
 mine.payments[0].payment.amount=-980;
 theirs.payments[0].payment.amount=-975;
 mine.payments.splice(1,1);
 theirs.payments[1].payment.id=9;
 mine.adjustments.opt[0].amount=2200;
 theirs.adjustments.note.push({date:20261201,note:'Call'});
 theirs.payments.push({id:'c',payment:{id:2,amount:-45,description:'Groceries'}});
 const a=compareSnapshots(original,mine,theirs),b=compareSnapshots(original,theirs,mine);
 assert.deepEqual(a.map(x=>[x.kind,x.ref,x.overlap]),[
  ['payment','a',true],['payment','b',false],['balance',20261201,false],['notes',null,false]
 ]);
 assert.equal(a[1].after,null);
 assert.equal(b.find(x=>x.ref==='c').before,null);
 assert.equal(b.some(x=>x.ref==='b'),false);
 assert.equal(b.find(x=>x.kind==='note').overlap,false);
 assert.deepEqual(compareSnapshots(mine,mine),[]);
});
test('local edit survives restart and preserves exact operation request after lost acknowledgement',async()=>{
 const disk=durable();const state=new SyncState(remote(1,base),disk.save);await state.edit({...base,payments:[{id:'a',amount:15},{id:'b',amount:20}]},{type:'edit',id:'a'},'Entry edited','operation-0001');
 const req=await state.prepare(async(s,r)=>({encrypted:s,revision:r}));const restored=new SyncState(disk.load(),disk.save);assert.deepEqual(await restored.prepare(()=>{throw Error('must reuse encrypted bytes')}),req);assert.equal(restored.value.working.payments[0].amount,15);assert.equal(req.operationId,'operation-0001');
 await restored.ack(remote(2,req.payload.encrypted));assert.equal(restored.value.pending.length,0);assert.equal(restored.value.revision,2);
});
test('a repeat upload reuses the durable request, and only the matching contents can clear it',async()=>{
 let writes=0;
 const state=new SyncState(remote(1,base),async()=>{writes++});
 const edited={...base,payments:[]};
 await state.edit(edited,{type:'delete'},'Deleted','receipt-fixture');
 const request=await state.prepare(async s=>({encrypted:s}));
 const before=writes;
 assert.deepEqual(await state.prepare(()=>{throw Error('already encrypted')}),request);
 assert.equal(writes,before);
 await assert.rejects(state.ack({...remote(2,base),operationId:request.operationId}),/does not match/);
 await assert.rejects(state.receive(remote(1,edited)),/different contents/);
 assert.equal(state.value.pending.length,1);
 assert.equal(writes,before);
 await state.ack({...remote(2,edited),operationId:request.operationId});
 assert.equal(state.value.pending.length,0);
 assert.deepEqual(state.value.working,edited);
});
test('storage failure cannot expose an edit as saved',async()=>{
 const state=new SyncState(remote(1,base),async()=>{throw Error('disk full')});await assert.rejects(state.edit({...base,payments:[]},{type:'delete'},'Deleted','operation-0002'),/disk full/);assert.deepEqual(state.value.working,base);assert.equal(state.value.pending.length,0);
});
test('remote poll and conflict preserve pending work, baseline and competing remote',async()=>{
 const disk=durable();const state=new SyncState(remote(1,base),disk.save);await state.edit({...base,payments:[]},{type:'delete'},'Deleted','operation-0003');await state.receive(remote(2,{...base,payments:[{id:'a',amount:99}]}));assert.equal(state.value.working.payments.length,0);assert.deepEqual(state.value.baseline,base);assert.equal(state.value.conflict.snapshot.payments[0].amount,99);
});
test('explicit reapply executes edits against remote to retain unrelated remote changes',async()=>{
 const disk=durable();const state=new SyncState(remote(1,base),disk.save);await state.edit({...base,payments:[{id:'a',amount:15},{id:'b',amount:20}]},{id:'a',amount:15},'Edited','operation-0004');await state.receive(remote(2,{...base,payments:[{id:'a',amount:10},{id:'b',amount:99}]}));await state.reapply(async(s,c)=>({...s,payments:s.payments.map(p=>p.id===c.id?{...p,amount:c.amount}:p)}),'operation-0005');assert.deepEqual(state.value.working.payments,[{id:'a',amount:15},{id:'b',amount:99}]);assert.equal(state.value.revision,2);assert.equal(state.value.pending[0].operationId,'operation-0005');
});
test('edits queued during a request are not lost by acknowledgement',async()=>{
 const disk=durable();const state=new SyncState(remote(1,base),disk.save);await state.edit({...base,payments:[]},{type:'delete'},'Deleted','operation-0006');await state.prepare(async s=>({encrypted:s}));await state.edit({...base,payments:[{id:'new',amount:3}]},{type:'add'},'Added','operation-0007');await state.ack(remote(2,{...base,payments:[]}));assert.equal(state.value.working.payments[0].id,'new');assert.equal(state.value.pending.length,1);assert.equal((await state.prepare(async s=>s)).expectedRevision,2);
});
test('domain mutation queued behind a remote refresh uses its newly durable working state',async()=>{
 const disk=durable();const state=new SyncState(remote(1,base),disk.save);const receive=state.receive(remote(2,{...base,payments:[{id:'a',amount:10},{id:'b',amount:99}]}));const edit=state.mutate(snapshot=>({...snapshot,payments:[...snapshot.payments,{id:'c',amount:4}]}),{type:'add'},'Added','operation-0008');await Promise.all([receive,edit]);assert.deepEqual(state.value.working.payments,[{id:'a',amount:10},{id:'b',amount:99},{id:'c',amount:4}]);
});
const edited=note=>({...base,notes:note});
const saved=(revision,snapshot,updatedAt)=>({revision,snapshot,updatedAt});
test('a service restored from a backup is reviewed even when nothing is waiting to be sent',async()=>{
 for(const back of [saved(2,edited('backup'),'t2'),saved(5,edited('someone else after the restore'),'t9')]){
  const disk=durable(),state=new SyncState(saved(5,edited('newest'),'t5'),disk.save);
  await state.receive(back,5);
  assert.equal(state.value.conflict.rewound,true);
  assert.equal(state.value.working.notes,'newest');
  await assert.rejects(state.edit(edited('later'),{type:'notes'},'Later'),/Review/);
  const other=new SyncState(disk.load(),disk.save);
  await state.keepLocal('operation-keep');
  const request=await state.prepare(async s=>s);
  assert.deepEqual([request.expectedRevision,request.expectedUpdatedAt,request.payload.notes],[back.revision,back.updatedAt,'newest']);
  await other.discard();
  assert.deepEqual([other.value.revision,other.value.working.notes,other.value.pending.length],[back.revision,back.snapshot.notes,0]);
 }
});
test('an answer asked for before an edit was accepted is not taken for a restored service',async()=>{
 const state=new SyncState(saved(1,base,'t1'),durable().save);
 await state.edit(edited('mine'),{type:'notes'},'Mine','operation-late');
 await state.prepare(async s=>s);
 await state.ack({...saved(2,edited('mine'),'t2'),operationId:'operation-late'});
 await state.receive(saved(1,base,'t1'),1);
 assert.equal(state.value.conflict,null);
 assert.equal(state.value.working.notes,'mine');
});
test('the same contents saved at another moment only renew the waiting request',async()=>{
 const state=new SyncState(saved(3,base,'t3'),durable().save);
 await state.edit(edited('mine'),{type:'notes'},'Mine','operation-time');
 assert.equal((await state.prepare(async s=>s)).expectedUpdatedAt,'t3');
 await state.receive(saved(3,base,'t8'),3);
 assert.equal(state.value.conflict,null);
 assert.equal(state.value.pending.length,1);
 assert.equal((await state.prepare(async s=>s)).expectedUpdatedAt,'t8');
});
test('refused edits can be given up without losing what the household has',async()=>{
 const state=new SyncState(saved(1,base,'t1'),durable().save);
 await state.edit(edited('refused'),{type:'notes'},'Refused','operation-refused');
 await state.prepare(async s=>s);
 await state.abandon();
 assert.deepEqual([state.value.pending.length,state.value.working,state.value.conflict],[0,base,null]);
});
test('one edit that no longer applies does not hold back the others',async()=>{
 const make=async()=>{
  const state=new SyncState(saved(1,base,'t1'),durable().save);
  await state.edit(edited('first'),{command:{type:'delete',id:'a'},operationId:'one'},'Removed A','one');
  await state.edit(edited('second'),{command:{type:'notes',notes:'second'},operationId:'two'},'Notes','two');
  await state.receive(saved(2,edited('theirs'),'t2'),1);
  return state;
 };
 const apply=async(snapshot,{command})=>{if(command.type==='delete')throw Error('That entry is gone.');return {...snapshot,notes:command.notes}};
 const state=await make();
 await assert.rejects(state.reapply(apply),error=>{assert.deepEqual(error.failed.map(f=>[f.operationId,f.summary,f.reason]),[['one','Removed A','That entry is gone.']]);return true});
 assert.ok(state.value.conflict,'nothing changes until the user decides');
 assert.equal(state.value.pending.length,2);
 const {failed}=await state.reapply(apply,'operation-rest',{skip:true});
 assert.equal(failed.length,1);
 assert.deepEqual([state.value.conflict,state.value.working.notes,state.value.pending[0].commands.map(c=>c.operationId)],[null,'second',['two']]);
 const stopped=await make();
 await assert.rejects(stopped.reapply(async()=>{throw Object.assign(Error('household changed'),{fatal:true})},'x',{skip:true}),/household changed/);
 assert.ok(stopped.value.conflict);
});
