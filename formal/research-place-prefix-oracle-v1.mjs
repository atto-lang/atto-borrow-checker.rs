// Research draft: Specify conservative place overlap for projected borrows
// Polonius / place-based lifetimes; complements existing closed-loan path oracle and disjoint-field work; no lifetime inference change.
// Scope: host-only finite oracle. NOT guest/compiler/runtime evidence or a general proof.
// Run: node formal/research-place-prefix-oracle-v1.mjs
// Wave 2: stronger finite model and regression assertions; not guest evidence.
// Wave 2: exhaustive finite model and regression assertions; not guest evidence.
(function suite(){
 const check=(x,m)=>{if(!x)throw Error(m)};
 // Root identity means a proven distinct allocation, not a variable or pointer spelling.
 // Only known product fields are disjoint; unknown aliasing, unions and other projections overlap.
 function overlap(a,b){if(a.root===null||b.root===null)return true;if(a.root!==b.root)return false;for(let i=0;i<Math.min(a.path.length,b.path.length);i++){const x=a.path[i],y=b.path[i];if(x.kind!=="field"||y.kind!=="field"||x.layout!=="product"||y.layout!=="product")return true;if(x.key!==y.key)return false;}return true;}
 const f=(key,layout="product")=>({kind:"field",key,layout}),p=(...path)=>({root:1,path});
 const cases=[[p(),p(f("a")),true],[p(f("a")),p(f("b")),false],[p(f("a")),p(f("a"),f("b")),true],[p({kind:"index",key:0}),p({kind:"index",key:1}),true],[p(f("a")),p(f("b","union")),true],[p(f("a","union")),p(f("b","union")),true],[p(f("a")),{root:null,path:[f("b")]},true],[p(f("a")),{root:2,path:[f("a")]},false]];
 for(const [a,b,w] of cases){check(overlap(a,b)===w,"expected overlap");check(overlap(b,a)===w,"symmetry");}
 const paths=[[],[f("a")],[f("b")],[f("a"),f("a")],[f("a"),f("b")]],leaves=[["a","a"],["a","b"],["b","a"],["b","b"]];
 for(const a of paths)for(const b of paths){const cover=(path,l)=>path.every((x,i)=>x.key===l[i]);check(overlap(p(...a),p(...b))===leaves.some(l=>cover(a,l)&&cover(b,l)),"leaf intersection oracle");}
})();
console.log("host model assertions passed");
