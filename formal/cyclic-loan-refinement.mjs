// Finite collecting-semantics safety oracle for cyclic explicit loans.
// This is a prospective abstract domain, not production CFG admission.
// V1 rejects cycles; no liveness, termination, general alias or type proof.
function verifyCyclicLoanRefinement(){
 const ops=["noop","issue0","issue1","end0","end1","use0","use1","read0","read1","write0","write1","via0","via1","trap","return"];
 const mutants=["may_authority","must_conflict","skip_backedge","drop_may_return","reset_join","end_all"];
 let graphs=0,cyclic=0,programs=0,accepted=0,rejected=0,maxWork=0;const witnesses={};
 const bit=i=>1<<i;
 function concrete(state,op,same,mode){
  let id=Number(op.slice(-1));const k=op.replace(/[01]$/,"");
  const live=i=>Boolean(state&bit(i)),owner=i=>same?0:i,exclusive=i=>Boolean(mode&bit(i));
  if(k==="return"||k==="trap")return state===0?state:null;
  if(k==="issue"){
   if(live(id)||[0,1].some(i=>live(i)&&owner(i)===owner(id)&&(exclusive(i)||exclusive(id))))return null;
   return state|bit(id);
  }
  if(["use","end","via"].includes(k)&&!live(id))return null;
  if(k==="read"&&[0,1].some(i=>live(i)&&owner(i)===id&&exclusive(i)))return null;
  if(k==="write"&&[0,1].some(i=>live(i)&&owner(i)===id))return null;
  if(k==="via"&&[0,1].some(i=>i!==id&&live(i)&&owner(i)===owner(id)))return null;
  return k==="end"?state&~bit(id):state;
 }
 function collecting(edges,p,same,mode){
  const seen=edges.map(()=>0),q=[[0,0]];seen[0]=1;
  for(let h=0;h<q.length;h++){
   const [n,state]=q[h],next=concrete(state,p[n],same,mode);
   if(next===null)return false;
   if(p[n]==="return")continue;
   for(const m of edges[n])if(!(seen[m]&bit(next))){seen[m]|=bit(next);q.push([m,next]);}
  }
  return true;
 }
 function abstract(edges,p,same,mode,mut=""){
  const may=edges.map(()=>-1),must=edges.map(()=>-1),q=[0],queued=new Set(q);
  may[0]=0;must[0]=0;let work=0;
  for(let h=0;h<q.length;h++){
   const n=q[h];queued.delete(n);work++;
   if(work>1+5*edges.length)throw Error("abstract work budget");
   let m=may[n],a=must[n],id=Number(p[n].slice(-1)),k=p[n].replace(/[01]$/,"");
   const owner=i=>same?0:i,exclusive=i=>Boolean(mode&bit(i));
   const authority=mut==="may_authority"?m:a,conflict=mut==="must_conflict"?a:m;
   if(k==="return"||k==="trap"){
    if((mut==="drop_may_return"&&k==="return"?a:m)!==0)return [false,work];
   }
   if(k==="issue"){
    if([0,1].some(i=>(conflict&bit(i))&&(i===id||(owner(i)===owner(id)&&(exclusive(i)||exclusive(id))))))return [false,work];
    m|=bit(id);a|=bit(id);
   }
   if(["use","end","via"].includes(k)&&!(authority&bit(id)))return [false,work];
   if(k==="read"&&[0,1].some(i=>(conflict&bit(i))&&owner(i)===id&&exclusive(i)))return [false,work];
   if(k==="write"&&[0,1].some(i=>(conflict&bit(i))&&owner(i)===id))return [false,work];
   if(k==="via"&&[0,1].some(i=>i!==id&&(conflict&bit(i))&&owner(i)===owner(id)))return [false,work];
   if(k==="end"){m=mut==="end_all"?0:m&~bit(id);a=mut==="end_all"?0:a&~bit(id);}
   if(k==="return")continue;
   for(const j of edges[n]){
    if(mut==="skip_backedge"&&j<=n)continue;
    const oldM=may[j],oldA=must[j],nm=oldM<0?m:oldM|m,na=oldA<0?a:oldA&a;
    const newM=mut==="reset_join"&&oldM>=0?oldM:nm;
    if(newM!==oldM||na!==oldA){may[j]=newM;must[j]=na;if(!queued.has(j)){q.push(j);queued.add(j);}}
   }
  }
  return [true,work];
 }
 function check(e,p,same,mode){
  programs++;
  const expect=collecting(e,p,same,mode),[actual,work]=abstract(e,p,same,mode);
  maxWork=Math.max(maxWork,work);
  if(expect!==actual)throw Error("refinement discrepancy "+JSON.stringify({e,p,same,mode,expect,actual}));
  if(expect)accepted++;else rejected++;
  for(const mut of mutants)if(!witnesses[mut]){
   const [changed]=abstract(e,p,same,mode,mut);
   if(changed!==expect)witnesses[mut]={edges:e,program:p,same,mode,expect,changed};
  }
 }
 for(let mask=0;mask<64;mask++){
  const e=[[],[],[]];for(let i=0;i<2;i++)for(let j=0;j<3;j++)if(mask&bit(3*i+j))e[i].push(j);
  if(e[0].length===0||e[1].length===0)continue;
  const reach=new Set([0]);for(const n of reach)for(const j of e[n])reach.add(j);
  if(reach.size!==3)continue;
  graphs++;if(e[0].includes(0)||e[1].includes(1)||(e[0].includes(1)&&e[1].includes(0)))cyclic++;
  for(const same of [false,true])for(let mode=0;mode<4;mode++)for(const a of ops.slice(0,-1))for(const b of ops.slice(0,-1))check(e,[a,b,"return"],same,mode);
 }
 const directed=[
  {e:[[1],[2],[1,3],[]],p:["issue0","use0","end0","return"]},
  {e:[[1],[2],[3],[1,4],[]],p:["noop","issue0","use0","end0","return"]},
  {e:[[1],[2],[3],[4],[]],p:["issue0","issue1","end0","use1","return"]},
  {e:[[1,2],[3],[3],[]],p:["noop","issue0","noop","return"]},
  {e:[[1],[2,3],[1],[4],[]],p:["issue0","noop","end0","end0","return"]},
  {e:[[1],[2,3],[4],[4],[5],[]],p:["issue0","noop","end0","noop","use0","return"]},
  {e:[[1,2],[3],[3],[4],[]],p:["noop","issue0","noop","issue1","return"]},
  {e:[[1],[2],[3],[4],[5],[]],p:["issue0","issue1","end0","use1","end1","return"]}
 ];
 for(const x of directed){graphs++;for(const same of [false,true])for(let mode=0;mode<4;mode++)check(x.e,x.p,same,mode);}
 if(Object.keys(witnesses).length!==mutants.length)throw Error("missing mutation witnesses "+JSON.stringify(witnesses));
 return {graphs,cyclicThreeNodeGraphs:cyclic,programs,accepted,rejected,maxWork,witnesses};
}
const result=verifyCyclicLoanRefinement();
const expected={"graphs":30,"cyclicThreeNodeGraphs":20,"programs":34560,"accepted":6381,"rejected":28179,"maxWork":7};
for(const [k,v] of Object.entries(expected))if(result[k]!==v)throw Error('inventory drift: '+k);
console.log(JSON.stringify(result,null,2));
