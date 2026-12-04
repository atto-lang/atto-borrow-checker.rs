// Bounded abstract explicit loan overlap oracle, not Rust or compiler qualification.
// All reachable ordered four-node DAGs; selected five-node shapes and six-node controls.
// Run: node formal/two-loan-path-oracle.mjs
function verifyTwoLoanPaths(){
 const layouts=[];for(const same of [false,true])for(const a of [false,true])for(const b of [false,true])layouts.push([{owner:0,exclusive:a},{owner:same?0:1,exclusive:b}]);
 const ops=["noop","issue0","issue1","end0","end1","use0","use1","read0","read1","write0","write1","trap","via0","via1"];
 const mutants=["union_must","intersection_may","ignore_issue_conflict","ignore_owner_read","ignore_owner_write","ignore_trap","end_all","ignore_via"],witnesses={};
 let graphs=0,programs=0,accepted=0,rejected=0;
 function oracle(edges,program,layout){
  function walk(i,live){
   const op=program[i],id=Number(op.slice(-1)),type=op.replace(/[01]$/,"");
   const matches=live.filter(l=>layout[l].owner===id);
   if(type==="issue"){
    if(live.some(l=>layout[l].owner===layout[id].owner&&(layout[l].exclusive||layout[id].exclusive)))return false;
    live=[...live,id];
   }else if(type==="end"||type==="use"||type==="via"){
    if(!live.includes(id))return false;
    if(type==="end")live=live.filter(l=>l!==id);
    if(type==="via"&&live.some(l=>l!==id&&layout[l].owner===layout[id].owner))return false;
   }else if(type==="read"&&matches.some(l=>layout[l].exclusive))return false;
   else if(type==="write"&&matches.length)return false;
   else if((type==="trap"||type==="return")&&live.length)return false;
   return edges[i].every(j=>walk(j,live));
  }return walk(0,[]);
 }
 function joined(edges,program,layout,mut=""){
  const may=Array(edges.length).fill(-1),must=may.slice();may[0]=must[0]=0;
  for(let i=0;i<edges.length;i++){
   let m=may[i],a=must[i];const op=program[i],id=Number(op.slice(-1)),bit=1<<id,type=op.replace(/[01]$/,"");
   if((type==="end"||type==="use"||type==="via")&&!(a&bit))return false;
   if(type==="return"&&m)return false;
   if(type==="trap"&&m&&mut!=="ignore_trap")return false;
   for(let l=0;l<2;l++)if(m&(1<<l)){
    const loan=layout[l];
    if(type==="issue"&&loan.owner===layout[id].owner&&(loan.exclusive||layout[id].exclusive)&&mut!=="ignore_issue_conflict")return false;
    if(type==="read"&&loan.owner===id&&loan.exclusive&&mut!=="ignore_owner_read")return false;
    if(type==="write"&&loan.owner===id&&mut!=="ignore_owner_write")return false;
    if(type==="via"&&loan.owner===layout[id].owner&&l!==id&&mut!=="ignore_via")return false;
   }
   if(type==="issue"){m|=bit;a|=bit;}
   if(type==="end"){m=mut==="end_all"?0:m&~bit;a=mut==="end_all"?0:a&~bit;}
   for(const j of edges[i]){
    may[j]=may[j]===-1?m:mut==="intersection_may"?may[j]&m:may[j]|m;
    must[j]=must[j]===-1?a:mut==="union_must"?must[j]|a:must[j]&a;
   }
  }return true;
 }
 function check(edges,program,layout){
  programs++;const expected=oracle(edges,program,layout),actual=joined(edges,program,layout);
  if(expected!==actual)throw Error("disagreement "+JSON.stringify({edges,program,layout,expected,actual}));
  if(expected)accepted++;else rejected++;
  for(const mut of mutants)if(!witnesses[mut]){
   const changed=joined(edges,program,layout,mut);
   if(changed!==expected)witnesses[mut]={edges,program,layout,expected,changed};
  }
 }
 const inventory=[],n=4,pairs=[];
 for(let i=0;i<n;i++)for(let j=i+1;j<n;j++)pairs.push([i,j]);
 for(let mask=0;mask<2**pairs.length;mask++){
  const e=Array.from({length:n},()=>[]);
  for(let k=0;k<pairs.length;k++)if(mask&(1<<k)){const [i,j]=pairs[k];e[i].push(j);}
  if(e.slice(0,-1).some(x=>!x.length))continue;
  const reach=new Set([0]);for(let i=0;i<n;i++)if(reach.has(i))for(const j of e[i])reach.add(j);
  if(reach.size===n)inventory.push(e);
 }
 inventory.push([[1],[2],[3],[4],[]],[[1,2],[3],[3],[4],[]],[[1],[2,3],[4],[4],[]]);
 for(const edges of inventory){
  graphs++;
  for(const layout of layouts)for(let code=0;code<ops.length**(edges.length-1);code++){
   let v=code,program=[];for(let i=0;i<edges.length-1;i++){program.push(ops[v%ops.length]);v=Math.floor(v/ops.length);}
   if(program.filter(x=>x==="issue0").length>1||program.filter(x=>x==="issue1").length>1)continue;
   check(edges,[...program,"return"],layout);
  }
 }
 // Six-node controls: two live loans, a through-loan write, and both explicit ends.
 // This models only the explicit overlap gate, not the separate write-authority/type gate.
 const chain=[[1],[2],[3],[4],[5],[]];graphs++;
 for(const layout of layouts)for(const via of ["via0","via1"])check(chain,["issue0","issue1",via,"end0","end1","return"],layout);
 if(Object.keys(witnesses).length!==mutants.length)throw Error("missing mutation "+JSON.stringify(Object.keys(witnesses)));
 return {graphs,layouts:layouts.length,programs,accepted,rejected,witnesses};
}
const result = verifyTwoLoanPaths();
const expected = {"graphs":14,"layouts":8,"programs":1084048,"accepted":53620,"rejected":1030428};
for (const [key,value] of Object.entries(expected)) if (result[key] !== value) throw Error('inventory drift: '+key);
console.log(JSON.stringify(result,null,2));

// Three-loan finite collecting-semantics refinement; abstract explicit-overlap only.
function verifyThreeLoanJoinRefinement(){
 // A family of concrete path states is represented by a set of 3-bit masks.
 // This model proves finite abstract transfer for a fixed operation and loan
 // identity configuration, not cyclic fixed points or the compiler implementation.
 const ops=["noop","trap","return","issue0","issue1","issue2","end0","end1","end2","use0","use1","use2","read0","read1","read2","write0","write1","write2","via0","via1","via2"];
 const mutants=["must_for_conflict","may_for_authority","end_all","issue_all","drop_may_at_return"],witnesses={};
 let families=0,checks=0,accepted=0,rejected=0;
 const summarize=states=>[states.reduce((a,b)=>a|b,0),states.reduce((a,b)=>a&b,7)];
 for(let owners=0;owners<27;owners++)for(let modes=0;modes<8;modes++){
  const owner=[owners%3,Math.floor(owners/3)%3,Math.floor(owners/9)];
  const exclusive=[0,1,2].map(i=>Boolean(modes&(1<<i)));
  function concrete(s,op){
   const t=op.replace(/[012]$/,""),id=Number(op.slice(-1)),bit=1<<id;
   const live=[0,1,2].filter(i=>s&(1<<i));
   if(t==="return"||t==="trap")return s===0?s:null;
   if(t==="issue"){
    if(live.includes(id)||live.some(i=>owner[i]===owner[id]&&(exclusive[i]||exclusive[id])))return null;
    return s|bit;
   }
   if(["use","end","via"].includes(t)&&!live.includes(id))return null;
   if(t==="read"&&live.some(i=>owner[i]===id&&exclusive[i]))return null;
   if(t==="write"&&live.some(i=>owner[i]===id))return null;
   if(t==="via"&&live.some(i=>i!==id&&owner[i]===owner[id]))return null;
   return t==="end"?s&~bit:s;
  }
  function abstract(m,a,op,mut=""){
   const t=op.replace(/[012]$/,""),id=Number(op.slice(-1)),bit=1<<id;
   const conflicting=mut==="must_for_conflict"?a:m,authority=mut==="may_for_authority"?m:a;
   let conflict=0;
   for(let i=0;i<3;i++)if(
    (t==="issue"&&(i===id||(owner[i]===owner[id]&&(exclusive[i]||exclusive[id]))))||
    (t==="read"&&owner[i]===id&&exclusive[i])||
    (t==="write"&&owner[i]===id)||
    (t==="via"&&i!==id&&owner[i]===owner[id]))conflict|=1<<i;
   if(t==="return"||t==="trap"){
    if((mut==="drop_may_at_return"&&t==="return"?a:m)!==0)return null;
   }
   if(conflicting&conflict)return null;
   if(["use","end","via"].includes(t)&&!(authority&bit))return null;
   if(t==="issue")return mut==="issue_all"?[7,7]:[m|bit,a|bit];
   if(t==="end")return mut==="end_all"?[0,0]:[m&~bit,a&~bit];
   return [m,a];
  }
  for(let family=1;family<256;family++){
   const states=Array.from({length:8},(_,i)=>i).filter(i=>family&(1<<i));
   // Exclude impossible concrete states with conflicting simultaneously live loans.
   if(states.some(s=>[0,1,2].some(i=>[0,1,2].some(j=>i<j&&(s&(1<<i))&&(s&(1<<j))&&owner[i]===owner[j]&&(exclusive[i]||exclusive[j])))))continue;
   families++;const [m,a]=summarize(states);
   for(const op of ops){
    checks++;const outputs=states.map(s=>concrete(s,op));
    const expected=outputs.includes(null)?null:summarize(outputs);
    const actual=abstract(m,a,op);
    const same=(x,y)=>x===null?y===null:y!==null&&x[0]===y[0]&&x[1]===y[1];
    if(!same(expected,actual))throw Error("refinement disagreement "+JSON.stringify({owner,exclusive,states,op,expected,actual}));
    if(expected===null)rejected++;else accepted++;
    for(const mut of mutants)if(!witnesses[mut]){
     const changed=abstract(m,a,op,mut);
     if(!same(expected,changed))witnesses[mut]={owner,exclusive,states,op,expected,changed};
    }
   }
  }
 }
 if(Object.keys(witnesses).length!==mutants.length)throw Error("missing negative control");
 return {configurations:216,families,checks,accepted,rejected,witnesses};
}
const threeLoan = verifyThreeLoanJoinRefinement();
const expectedThreeLoan = {"configurations":216,"families":29448,"checks":618408,"accepted":130680,"rejected":487728};
for(const [key,value] of Object.entries(expectedThreeLoan)) if(threeLoan[key] !== value) throw Error('three-loan inventory drift: '+key);
console.log(JSON.stringify(threeLoan,null,2));
