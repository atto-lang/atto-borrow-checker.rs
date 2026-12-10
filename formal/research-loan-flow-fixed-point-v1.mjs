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

// Independent paired MAY/MUST collecting check; MAY is for conflicts, MUST for authority.
function pairedLoanFlow(){
  // A restricted two-loan, three-node CFG. Fixed, authenticated kill/gen masks;
  // no claim about inferred origins, source completeness, or compiler admission.
  const check=(ok,msg)=>{if(!ok)throw Error(msg)};
  const masks=[];
  for(let k=0;k<4;k++)for(let g=0;g<4;g++)if(!(k&g))masks.push({k,g});
  const f=(x,t)=>(x&~t.k)|t.g;
  function solve(succ,ts){
    const may=[0,-1,-1],must=[0,-1,-1],outMay=[-1,-1,-1],outMust=[-1,-1,-1];
    const queue=[0],queued=new Set(queue);
    for(let i=0;i<queue.length;i++){
      check(i<100,"work bound");const n=queue[i];queued.delete(n);
      const a=f(may[n],ts[n]),b=f(must[n],ts[n]);
      if(a===outMay[n]&&b===outMust[n])continue;
      outMay[n]=a;outMust[n]=b;
      for(const j of succ[n]){
        const x=may[j]<0?a:may[j]|a,y=must[j]<0?b:must[j]&b;
        if(x!==may[j]||y!==must[j]){
          may[j]=x;must[j]=y;
          if(!queued.has(j)){queued.add(j);queue.push(j);}
        }
      }
    }
    return [may,must,outMay,outMust];
  }
  function collect(succ,ts){
    const incoming=[[],[],[]],outgoing=[[],[],[]],queue=[[0,0]],seen=new Set();
    for(let i=0;i<queue.length;i++){
      const [n,x]=queue[i],key=4*n+x;if(seen.has(key))continue;seen.add(key);
      incoming[n].push(x);
      let y=0;for(const bit of [1,2])if((ts[n].g&bit)||((x&bit)&&!(ts[n].k&bit)))y+=bit;
      outgoing[n].push(y);for(const j of succ[n])queue.push([j,y]);
    }
    const fold=(lists,meet)=>lists.map(xs=>xs.length?xs.reduce((a,b)=>meet?a&b:a|b):-1);
    return [fold(incoming,false),fold(incoming,true),fold(outgoing,false),fold(outgoing,true)];
  }
  let cases=0,ambiguous=0,mayAsAuthority=null,mustAsConflict=null;
  for(let graph=0;graph<512;graph++){
    const succ=[0,1,2].map(i=>[0,1,2].filter(j=>graph&(1<<(3*i+j))));
    for(const a of masks)for(const b of masks)for(const c of masks){
      const ts=[a,b,c],got=solve(succ,ts),expected=collect(succ,ts);
      for(let i=0;i<4;i++)for(let j=0;j<3;j++)check(got[i][j]===expected[i][j],"paired collecting semantics mismatch");
      for(let p=0;p<3;p++)if(got[0][p]>=0){
        check((got[0][p]&got[1][p])===got[1][p],"must not subset of may");
        for(const bit of [1,2])if((got[0][p]&bit)&&!(got[1][p]&bit)){
          ambiguous++;
          // A may-live reference must not authorize a dereference on all paths.
          if(!mayAsAuthority)mayAsAuthority={graph,ts,p,bit,may:got[0][p],must:got[1][p]};
          // A must-live conflict check alone misses a possible conflicting loan.
          if(!mustAsConflict)mustAsConflict={graph,ts,p,bit,may:got[0][p],must:got[1][p]};
        }
      }
      cases++;
    }
  }
  check(cases===373248&&ambiguous>0&&mayAsAuthority&&mustAsConflict,"coverage");
  return {cases,ambiguous,mayAsAuthority,mustAsConflict,scope:"bounded paired MAY/MUST collecting equality; host model only"};
}
console.log(JSON.stringify(pairedLoanFlow(), null, 2));

// Edge-local transitions and multiple entry seeds; finite lattice work bound.
function edgeLoanRefinement(){
  // Restricted one-loan edge-sensitive CFG: two nodes, all directed edges
  // independently absent/identity/kill/gen, arbitrary concrete entry seeds.
  const check=(ok,msg)=>{if(!ok)throw Error(msg)};
  const bottom=0,zero=1,one=2,both=3;
  // Abstract interval encoded as subset of possible boolean loan values.
  const rank=x=>x===bottom?0:x===both?2:1;
  const transf=(x,t)=>x===bottom?bottom:t===1?x:t===2?zero:one;
  function solve(edges,nodes,seeds,reverse=false,mutant="none"){
    const incoming=seeds.slice(),outgoing=[bottom,bottom],queue=[],queued=new Set();
    let updates=0,visits=0;
    function enqueue(n){if(!queued.has(n)){queued.add(n);queue.push(n)}}
    const order=reverse?[1,0]:[0,1];
    for(const n of order)if(incoming[n]){updates++;enqueue(n)}
    while(queue.length){
      const n=reverse?queue.pop():queue.shift();queued.delete(n);visits++;
      const out=transf(incoming[n],nodes[n]);
      if(out===outgoing[n])continue;
      outgoing[n]=out;
      for(const j of order){
        const edge=edges[2*n+j];if(!edge)continue;
        const value=mutant==="ignore_edge"?out:transf(out,edge);
        const old=incoming[j],next=old|value;
        if(next!==old){
          check(rank(next)>rank(old),"strict rank increase");
          incoming[j]=next;updates++;enqueue(j);
        }
      }
      check(updates<=4&&visits<=4,"finite lattice work bound");
    }
    return {incoming,outgoing,updates,visits};
  }
  // Concrete reachability explores individual (node, loan value) states.
  function collect(edges,nodes,seeds){
    const seen=new Set(),todo=[],incoming=[0,0],outgoing=[0,0];
    for(let n=0;n<2;n++)for(let v=0;v<2;v++)if(seeds[n]&(1<<v))todo.push([n,v]);
    const action=(v,t)=>t===2?0:t===3?1:v;
    for(let i=0;i<todo.length;i++){
      const [n,v]=todo[i],key=2*n+v;if(seen.has(key))continue;seen.add(key);
      incoming[n]|=1<<v;
      const out=action(v,nodes[n]);outgoing[n]|=1<<out;
      for(let j=0;j<2;j++){
        const edge=edges[2*n+j];if(edge)todo.push([j,action(out,edge)]);
      }
    }
    return {incoming,outgoing};
  }
  const same=(a,b)=>a.incoming.every((x,i)=>x===b.incoming[i])&&a.outgoing.every((x,i)=>x===b.outgoing[i]);
  let cases=0,worklistOrders=0,maxVisits=0,mixed=0,witness=null;
  for(let code=0;code<256;code++){
    const edges=[0,1,2,3].map(i=>(code>>(2*i))&3);
    for(let a=1;a<=3;a++)for(let b=1;b<=3;b++)for(let x=0;x<4;x++)for(let y=0;y<4;y++){
      const nodes=[a,b],seeds=[x,y],expected=collect(edges,nodes,seeds);
      for(const reverse of [false,true]){
        const got=solve(edges,nodes,seeds,reverse);
        check(same(got,expected),"edge transfer collecting mismatch");
        maxVisits=Math.max(maxVisits,got.visits);worklistOrders++;
      }
      if(expected.incoming.includes(both))mixed++;
      if(!witness&&!same(solve(edges,nodes,seeds,false,"ignore_edge"),expected))witness={edges,nodes,seeds,expected};
      cases++;
    }
  }
  check(cases===36864&&worklistOrders===73728&&maxVisits<=4&&mixed>0&&witness,"coverage");
  return {cases,worklistOrders,maxVisits,mixed,witness,scope:"two-node one-loan finite edge kill/gen and arbitrary entry seeds; not compiler proof"};
}
console.log(JSON.stringify(edgeLoanRefinement(), null, 2));
