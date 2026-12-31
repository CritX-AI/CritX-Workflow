/* Shared deterministic incision geometry. No page, content or motion-policy dependencies. */
(() => {
  'use strict';
  const NS='http://www.w3.org/2000/svg';
  const schedules=[[29,-7],[37,-19],[31,-13],[41,-29]];
  const element=(tag,attrs,parent)=>{
    const node=document.createElementNS(NS,tag);
    for(const [key,value] of Object.entries(attrs))node.setAttribute(key,String(value));
    if(parent)parent.append(node);
    return node;
  };
  const n=value=>Number(value.toFixed(2));
  function random(seed){let state=seed>>>0;return()=>{state=(state+0x6d2b79f5)>>>0;let x=Math.imul(state^(state>>>15),1|state);x^=x+Math.imul(x^(x>>>7),61|x);return((x^(x>>>14))>>>0)/4294967296;};}
  function route(points,smooth){
    let d=`M${points[0].map(n).join(',')}`;
    for(let i=1;i<points.length;i++){
      if(!smooth){d+=`L${points[i].map(n).join(',')}`;continue;}
      const previous=points[Math.max(0,i-2)],a=points[i-1],b=points[i],next=points[Math.min(points.length-1,i+1)];
      d+=`C${n(a[0]+(b[0]-previous[0])*.16)},${n(a[1]+(b[1]-previous[1])*.16)} ${n(b[0]-(next[0]-a[0])*.16)},${n(b[1]-(next[1]-a[1])*.16)} ${n(b[0])},${n(b[1])}`;
    }
    return d;
  }
  function render(options={}){
    const brand=options.brand==='ares'?'ares':'hephaestus',smooth=brand==='ares';
    const intricate=options.complexity==='intricate',heading=options.kind==='heading',generated=options.document==='generated';
    const seed=Number.isFinite(options.seed)?options.seed:4187,rng=random(seed);
    const svg=element('svg',{xmlns:NS,viewBox:heading?'0 0 500 12':'0 0 1000 800',preserveAspectRatio:'none','aria-hidden':'true',focusable:'false',style:'pointer-events:none'});
    let paths=0,currents=0;
    function stroke(d,color,width,opacity,transform='',current=false){
      const attrs={d,fill:'none',stroke:`var(--etch-${color})`,'stroke-width':width,'stroke-opacity':opacity,'vector-effect':'non-scaling-stroke','stroke-linecap':'butt','stroke-linejoin':smooth?'round':'miter'};
      if(transform)attrs.transform=transform;
      // Fixed light windows brighten in place; no moving dash can pull a strand outward.
      if(current){const index=currents++,[duration,delay]=schedules[index];Object.assign(attrs,{class:'etch-current',pathLength:1,'stroke-dasharray':'.12 .88','stroke-dashoffset':index%2?-.64:-.22,style:`--etch-duration:${duration}s;--etch-delay:${delay}s`});}
      element('path',attrs,svg);paths++;
    }
    function cut(d,{weight=.65,light=.48,accent=false,transform='',current=false}={}){
      stroke(d,'shadow',weight+.35,.9,`${transform} translate(.65 .8)`);
      stroke(d,'light',weight,light,`${transform} translate(-.3 -.4)`);
      if(accent)stroke(d,'accent',weight*.7,.34,transform);
      if(current&&currents<4)stroke(d,'current',weight+.2,.8,transform,true);
    }
    const phase=rng()*Math.PI*2;
    if(heading){
      const count=intricate?3:2;
      for(let j=0;j<count;j++){
        const y=6+(j-(count-1)/2)*2.4;
        cut(`M0,${n(y)}L500,${n(y)}`,{light:j===0?.42:.25,weight:j===0?.5:.35,accent:j===0});
      }
    }else{
      const count=intricate?17:8;
      for(const side of [-1,1]){
        const transform=side===1?'translate(1000 0) scale(-1 1)':'';
        for(let j=0;j<count;j++){
          const base=11+j*(intricate?3:6.2);
          // Both ends stay on their rail; seeded bends are bounded within the margin.
          const points=Array.from({length:11},(_,i)=>{const y=i*80,envelope=Math.sin(i/10*Math.PI);return[base+17+8*envelope*Math.sin(i*.74+phase*.15),y];});
          cut(route(points,smooth),{weight:j%5===0?.85:.48,light:j%5===0?.64:.32,accent:j%6===0,transform,current:j===5||j===count-3});
        }
        if(intricate){
          for(const center of [210,595]){
            for(let j=0;j<10;j++){
              const y=center+j*4.1;
              cut(smooth?`M17,${n(y)}C38,${n(y-13)} 57,${n(y+23)} 83,${n(y+9)}`:`M17,${n(y)}L43,${n(y-10)}L59,${n(y+18)}L83,${n(y+9)}`,{weight:.4,light:.24,transform});
            }
          }
        }
        if(!generated){
          for(let j=0;j<(intricate?7:3);j++){
            const d=smooth?`M0,${7+j*2.7}C45,${7+j*2.7} 76,${36-j*1.2} ${120+j*5},0`:`M0,${7+j*2.7}L55,${7+j*2.7}L${86+j*2},${27-j}L${120+j*5},0`;
            cut(d,{weight:.45,light:.35,transform});
            cut(d,{weight:.45,light:.35,transform:`${transform} translate(0 800) scale(1 -1)`});
          }
        }
      }
    }
    svg.dataset.etchBrand=brand;svg.dataset.etchKind=heading?'heading':'margin';svg.dataset.etchDocument=generated?'generated':'docs';
    svg.dataset.etchPathCount=String(paths);svg.dataset.etchPathBound=heading?'7':'220';
    return svg;
  }
  window.CritxEtching=Object.freeze({render});
})();
