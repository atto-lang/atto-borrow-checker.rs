// Research draft: Specify conservative place overlap for projected borrows
// Polonius / place-based lifetimes; complements existing closed-loan path oracle and disjoint-field work; no lifetime inference change.
// Scope: host-only finite oracle. NOT guest/compiler/runtime evidence or a general proof.
// Run: node formal/research-place-prefix-oracle-v1.mjs
(function suite(){
 const check=(v,m)=>{if(!v)throw Error(m)};
 function overlap(a,b){if(a.root!==b.root)return false;for(let i=0;i<Math.min(a.path.length,b.path.length);i++){const x=a.path[i],y=b.path[i];if(x.kind==="unknown"||y.kind==="unknown")return true;if(x.kind!==y.kind)return true;if(x.key!==y.key)return false;}return true;}
 const f=key=>({kind:"field",key}),u={kind:"unknown"};const p=(...path)=>({root:"same allocation",path});
 const cases=[[p(),p(f("a")),true],[p(f("a")),p(f("b")),false],[p(f("a")),p(f("a"),f("b")),true],[p(u),p(f("b")),true],[p(f("a")),p(f("a")),true],[p(f("a")),{root:"distinct allocation",path:[f("a")]},false]];
 for(const [a,b,want] of cases){check(overlap(a,b)===want,"overlap");check(overlap(b,a)===want,"symmetry");}
 check(cases.some(([a,b,w])=>!w&&a.root===b.root),"disjoint-field witness");
})();
console.log("host model assertions passed");
