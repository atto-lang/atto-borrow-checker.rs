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
