// Polonius-inspired restricted may-loan flow, not a full Polonius implementation or soundness proof.
// Assumes compiler-authenticated independent loan identities and complete per-node kill/gen inventory.
// Compare least-fixed-point worklist with explicit collecting path semantics, including cycles and unreachable nodes.
// Run: node formal/research-loan-flow-fixed-point-v1.mjs
function loanFlow(){
 const assert=(x,m)=>{if(!x)throw Error(m)};
 const N=3,all=3;
 // Each bit is a distinct, compiler-authenticated loan. A node applies kill then gen.
 const transfers=[];for(let k=0;k<=all;k++)for(let g=0;g<=all;g++)if(!(k&g))transfers.push({k,g});
 const f=(x,t)=>(x&~t.k)|t.g;
 const successors=(graph,i)=>[0,1,2].filter(j=>graph&(1<<(3*i+j)));
 // Reachability is distinct from empty loan set; null denotes unreachable.
 function solve(succ,ts,mutant="none"){
  const entry=[0,null,null],exit=[null,null,null],q=[0],queued=new Set(q);
  for(let i=0;i<q.length;i++){
   assert(i<100,"work budget");const n=q[i];queued.delete(n);
   const out=mutant==="ignore_kill"?entry[n]|ts[n].g:f(entry[n],ts[n]);
   if(exit[n]===out)continue;exit[n]=out;
   for(const j of succ[n]){
    const next=entry[j]===null?out:mutant==="intersect_join"?entry[j]&out:entry[j]|out;
    if(next!==entry[j]){entry[j]=next;if(!queued.has(j)){queued.add(j);q.push(j);}}
   }
  }return {entry,exit};
 }
 // Independent collecting semantics: enumerate (node, exact incoming loan mask).
 function collect(succ,ts){
  const seen=new Set(),work=[[0,0]],entry=[null,null,null],exit=[null,null,null];
  for(let i=0;i<work.length;i++){
   const [n,mask]=work[i],id=n*4+mask;if(seen.has(id))continue;seen.add(id);
   entry[n]=(entry[n]??0)|mask;
   // Compute individual loan transitions, not the bitset transfer used by solve.
   let out=0;
   for(const bit of [1,2])if((ts[n].g&bit)||((mask&bit)&&!(ts[n].k&bit)))out+=bit;
   exit[n]=(exit[n]??0)|out;for(const j of succ[n])work.push([j,out]);
  }return {entry,exit};
 }
 let algebra=0;for(const t of transfers)for(let a=0;a<=all;a++)for(let b=0;b<=all;b++){
  assert(f(a|b,t)===(f(a,t)|f(b,t)),"join distributivity");
  if((a&b)===a)assert((f(a,t)&f(b,t))===f(a,t),"monotonicity");algebra++;
 }
 let graphs=0,cases=0,unreachable=0,loop=0;const mutations={};
 for(let graph=0;graph<512;graph++){
  const succ=[0,1,2].map(i=>successors(graph,i));graphs++;
  for(const a of transfers)for(const b of transfers)for(const c of transfers){
   const ts=[a,b,c],ref=collect(succ,ts),got=solve(succ,ts),eq=(x,y)=>JSON.stringify(x)===JSON.stringify(y);
   assert(eq(ref,got),"collecting semantics disagreement");cases++;
   if(ref.entry.includes(null))unreachable++;if(succ.some((s,i)=>s.includes(i)))loop++;
   for(const m of ["ignore_kill","intersect_join"])if(!mutations[m]&&!eq(ref,solve(succ,ts,m)))mutations[m]={graph,ts,expected:ref,actual:solve(succ,ts,m)};
  }
 }
 assert(cases===512*729&&Object.keys(mutations).length===2&&unreachable&&loop,"coverage");
 // Diagnostic abstraction: a MAY-live loan is sufficient for a conflict; this does not infer loan validity.
 return {graphs,cases,algebra,unreachable,loop,mutations,scope:"3-node CFG, 2 independent loan bits, fixed kill/gen masks, empty entry; collecting semantics equality only"};
}
console.log(JSON.stringify(loanFlow(), null, 2));
