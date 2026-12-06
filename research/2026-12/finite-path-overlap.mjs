// Research prototype; NOT normative or guest evidence.
// Oxide (2019), https://arxiv.org/abs/1903.00982; Tree Borrows (2025), https://plf.inf.ethz.ch/research/pldi25-tree-borrows.html
// atto-borrow-checker.rs#52 and #76 retain canonical checker/typestate work. This tests only finite prefix overlap, not regex closure, cyclic MIR or loan cleanup.
// Run: node research/2026-12/finite-path-overlap.mjs
function test(){
 const assert=(v,m)=>{if(!v)throw Error(m)};
 const alphabet=["a","b","*"];const paths=[[]];for(let d=0;d<3;d++)for(const p of paths.filter(p=>p.length===d))for(const x of alphabet)paths.push([...p,x]);
 const concrete=p=>p.reduce((acc,x)=>acc.flatMap(a=>(x==="*"?["a","b"]:[x]).map(y=>[...a,y])),[[]]);
 const overlaps=(a,b)=>a.slice(0,Math.min(a.length,b.length)).every((x,i)=>x==="*"||b[i]==="*"||x===b[i]);
 const prefix=(a,b)=>a.length<=b.length&&a.every((v,i)=>v===b[i]);
 let count=0;
 for(const a of paths)for(const b of paths){const expected=concrete(a).some(x=>concrete(b).some(y=>prefix(x,y)||prefix(y,x)));assert(overlaps(a,b)===expected,"finite overlap mismatch");assert(overlaps(a,b)===overlaps(b,a),"symmetry");count++}
 assert(!overlaps(["a"],["b"]),"distinct field");assert(overlaps([],["a","b"]),"parent conflicts");assert(overlaps(["*"],["a"]),"wildcard");
 return {cases:count,scope:"finite paths length <= 3, two concrete fields and wildcard"};
}
console.log(JSON.stringify(test()));
