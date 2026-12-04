// Exhaustive bounded reference check, not a Rust implementation or compiler qualification.
export function verifyClosedLoanPaths(){
 const n=5, pairs=[];
 for(let i=0;i<n;i++)for(let j=i+1;j<n;j++)pairs.push([i,j]);
 const verbs=["noop","issue","marker","use","end","conflict","trap"];
 const mutants=["union_must","intersection_may","skip_end_guard","must_return","ignore_conflict","ignore_trap"];
 const witnesses={};let graphs=0,programs=0,accepted=0,rejected=0,pathsChecked=0;
 function reference(edges,ops){
  function walk(i,live){
   const op=ops[i];
   if((op==="marker"||op==="use"||op==="end")&&!live)return false;
   if((op==="conflict"||op==="trap"||op==="return")&&live)return false;
   if(op==="issue")live=true;
   if(op==="end")live=false;
   if(i===n-1)return true;
   return edges[i].every(j=>walk(j,live));
  }
  return walk(0,false);
 }
 function dataflow(edges,ops,mutation){
  const may=Array(n).fill(null),must=Array(n).fill(null);may[0]=must[0]=false;
  for(let i=0;i<n;i++){
   let p=may[i],a=must[i];const op=ops[i];
   if((op==="marker"||op==="use"||(op==="end"&&mutation!=="skip_end_guard"))&&!a)return false;
   if(op==="return"&&(mutation==="must_return"?a:p))return false;
   if(op==="conflict"&&p&&mutation!=="ignore_conflict")return false;
   if(op==="trap"&&p&&mutation!=="ignore_trap")return false;
   if(op==="issue")a=p=true;
   if(op==="end")a=p=false;
   for(const j of edges[i]){
    may[j]=may[j]===null?p:(mutation==="intersection_may"?may[j]&&p:may[j]||p);
    must[j]=must[j]===null?a:(mutation==="union_must"?must[j]||a:must[j]&&a);
   }
  }
  return true;
 }
 for(let mask=0;mask<2**pairs.length;mask++){
  const edges=Array.from({length:n},()=>[]);
  for(let k=0;k<pairs.length;k++)if(mask&(1<<k)){const [i,j]=pairs[k];edges[i].push(j)}
  if(edges.slice(0,-1).some(e=>e.length===0))continue;
  const reachable=new Set([0]);for(let i=0;i<n;i++)if(reachable.has(i))for(const j of edges[i])reachable.add(j);
  if(reachable.size!==n)continue;
  graphs++;
  const pathCounts=[1,0,0,0,0];for(let i=0;i<n;i++)for(const j of edges[i])pathCounts[j]+=pathCounts[i];
  for(let code=0;code<verbs.length**(n-1);code++){
   let v=code;const ops=[];for(let i=0;i<n-1;i++){ops.push(verbs[v%verbs.length]);v=Math.floor(v/verbs.length)}ops.push("return");
   if(ops.filter(x=>x==="issue").length>1)continue;
   programs++;pathsChecked+=pathCounts[n-1];
   const expected=reference(edges,ops),actual=dataflow(edges,ops,"");
   if(expected!==actual)throw Error("dataflow/path disagreement "+JSON.stringify({edges,ops,expected,actual}));
   if(expected)accepted++;else rejected++;
   for(const m of mutants)if(!witnesses[m]){
    const changed=dataflow(edges,ops,m);
    if(changed!==expected)witnesses[m]={edges,ops,expected,changed};
   }
  }
 }
 if(Object.keys(witnesses).length!==mutants.length)throw Error("missing mutation witness");
 return {graphs,programs,accepted,rejected,pathsRepresented:pathsChecked,witnesses,scope:"all ordered five-node reachable DAGs with a single return sink, one arbitrary loan, at most one issue, abstract conflict and trap operations; no Rust implementation, SSA or compiler refinement"};
}
