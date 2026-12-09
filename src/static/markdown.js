'use strict';
// Text-only Markdown renderer. Never parses model text as HTML or executes it.
function renderAtomicMarkdown(target, source) {
 const remembered=new Set([...target.querySelectorAll('details[open]')].map(e=>e.dataset.markdownKey));
 const root=document.createDocumentFragment();let key=0;
 const make=(tag,text)=>{const node=document.createElement(tag);if(text!==undefined)node.textContent=text;return node;};
 function inline(parent, text, depth=0){
  if(depth>10){parent.append(document.createTextNode(text));return;}
  if(text.length>4096){for(let offset=0;offset<text.length;offset+=4096)inline(parent,text.slice(offset,offset+4096),depth);return;}
  const pattern=/(`+)([^`\n]+?)\1|\[([^\]\n]+)\]\(([^\s)]+)\)|(\*\*|__)([^\n]+?)\5|(~~)([^\n]+?)\7|(\|\|)([^\n]+?)\9|(\*|_)([^\n]+?)\11/g;
  let end=0,m;while((m=pattern.exec(text))!==null){
   parent.append(document.createTextNode(text.slice(end,m.index)));let node;
   if(m[1])node=make('code',m[2]);
   else if(m[3]){let url;try{url=new URL(m[4]);}catch{}if(url&&['http:','https:','mailto:'].includes(url.protocol)&&!url.username&&!url.password){node=make('a',m[3]);node.href=url.href;node.target='_blank';node.rel='noopener noreferrer';node.referrerPolicy='no-referrer';}else node=make('span',m[0]);}
   else if(m[5]){node=make('strong');inline(node,m[6],depth+1);}
   else if(m[7]){node=make('del');inline(node,m[8],depth+1);}
   else if(m[9]){node=make('details');node.className='inline-spoiler';node.dataset.markdownKey=String(key++);node.open=remembered.has(node.dataset.markdownKey);node.append(make('summary','Спойлер'));const body=make('span');inline(body,m[10],depth+1);node.append(body);}
   else {node=make('em');inline(node,m[12],depth+1);}
   parent.append(node);end=pattern.lastIndex;
  }parent.append(document.createTextNode(text.slice(end)));
 }
 function codeBlock(parent,content,language){
  const box=make('div');box.className='code-block';const bar=make('div');bar.className='code-toolbar';bar.append(make('span',language||'Код'));
  const copy=make('button','Копировать код');copy.type='button';copy.onclick=async()=>{try{await navigator.clipboard.writeText(content);copy.textContent='Скопировано';}catch{copy.textContent='Выделите код вручную';}};bar.append(copy);
  const pre=make('pre'),code=make('code',content);pre.append(code);box.append(bar,pre);parent.append(box);
 }
 const cells=line=>line.trim().replace(/^\|/,'').replace(/\|$/,'').split(/(?<!\\)\|/).map(x=>x.trim().replace(/\\\|/g,'|'));
 const tableDivider=line=>line.includes('|')&&cells(line).every(x=>/^:?-{3,}:?$/.test(x));
 function blocks(parent,lines,depth=0){
  if(depth>10){parent.append(make('p',lines.join('\n')));return;}
  let i=0;
  const special=line=>/^\s*(?:#{1,6}\s|```|~~~|:::|>|[-+*]\s|\d+[.)]\s|(?:-{3,}|\*{3,}|_{3,})\s*$)/.test(line);
  while(i<lines.length){let line=lines[i];if(!line.trim()){i++;continue;}
   const fence=line.match(/^\s*(`{3,}|~{3,})\s*([^\s`]*)[^\n]*$/);
   if(fence){const start=fence[1][0],min=fence[1].length,content=[];i++;while(i<lines.length&&!new RegExp('^\\s*'+start+'{'+min+',}\\s*$').test(lines[i]))content.push(lines[i++]);if(i<lines.length)i++;codeBlock(parent,content.join('\n'),fence[2]);continue;}
   const spoiler=line.match(/^\s*:::\s*(?:spoiler|details|спойлер)(?:\s+(.*))?$/i);
   if(spoiler){const d=make('details');d.className='markdown-spoiler';d.dataset.markdownKey=String(key++);d.open=remembered.has(d.dataset.markdownKey);d.append(make('summary',spoiler[1]||'Подробнее'));const inner=[];i++;while(i<lines.length&&!/^\s*:::\s*$/.test(lines[i]))inner.push(lines[i++]);if(i<lines.length)i++;const b=make('div');blocks(b,inner,depth+1);d.append(b);parent.append(d);continue;}
   // Allow only the conventional details wrapper; all other raw HTML remains text.
   if(/^\s*<details>\s*$/i.test(line)){let title='Подробнее';const inner=[];i++;if(i<lines.length){const summary=lines[i].match(/^\s*<summary>(.*?)<\/summary>\s*$/i);if(summary){title=summary[1];i++;}}while(i<lines.length&&!/^\s*<\/details>\s*$/i.test(lines[i]))inner.push(lines[i++]);if(i<lines.length)i++;const d=make('details');d.className='markdown-spoiler';d.dataset.markdownKey=String(key++);d.open=remembered.has(d.dataset.markdownKey);d.append(make('summary',title));const b=make('div');blocks(b,inner,depth+1);d.append(b);parent.append(d);continue;}
   const heading=line.match(/^\s{0,3}(#{1,6})\s+(.+?)\s*#*$/);if(heading){const h=make('h'+heading[1].length);inline(h,heading[2]);parent.append(h);i++;continue;}
   if(/^\s*(?:-{3,}|\*{3,}|_{3,})\s*$/.test(line)){parent.append(make('hr'));i++;continue;}
   if(i+1<lines.length&&line.includes('|')&&tableDivider(lines[i+1])){
    const wrap=make('div');wrap.className='table-scroll';const table=make('table'),head=make('thead'),row=make('tr'),headers=cells(line);for(const cell of headers){const th=make('th');inline(th,cell);row.append(th);}head.append(row);table.append(head);i+=2;const body=make('tbody');while(i<lines.length&&lines[i].includes('|')&&lines[i].trim()){const row=make('tr'),values=cells(lines[i++]);for(let col=0;col<headers.length;col++){const td=make('td');inline(td,values[col]||'');row.append(td);}body.append(row);}table.append(body);wrap.append(table);parent.append(wrap);continue;
   }
   if(/^\s*>/.test(line)){const quote=[];while(i<lines.length&&/^\s*>/.test(lines[i]))quote.push(lines[i++].replace(/^\s*> ?/,''));const b=make('blockquote');blocks(b,quote,depth+1);parent.append(b);continue;}
   const list=line.match(/^\s{0,3}([-+*]|\d+[.)])\s+(.+)$/);
   if(list){const ordered=/^\d/.test(list[1]),ul=make(ordered?'ol':'ul');if(ordered)ul.start=parseInt(list[1],10);while(i<lines.length){const item=lines[i].match(/^\s{0,3}([-+*]|\d+[.)])\s+(.+)$/);if(!item||/^\d/.test(item[1])!==ordered)break;i++;const li=make('li');const task=item[2].match(/^\[([ xX])\]\s+(.*)$/);if(task){li.className='task-item';const check=make('input');check.type='checkbox';check.checked=task[1].toLowerCase()==='x';check.disabled=true;li.append(check);inline(li,task[2]);}else inline(li,item[2]);const nested=[];while(i<lines.length&&/^\s{2,}\S/.test(lines[i]))nested.push(lines[i++].replace(/^ {2,4}/,''));if(nested.length)blocks(li,nested,depth+1);ul.append(li);}parent.append(ul);continue;}
   const p=make('p'),paragraph=[line];i++;while(i<lines.length&&lines[i].trim()&&!special(lines[i])&&!(i+1<lines.length&&tableDivider(lines[i+1]))){paragraph.push(lines[i++]);}paragraph.forEach((s,n)=>{if(n)p.append(make('br'));inline(p,s);});parent.append(p);
  }
 }
 blocks(root,String(source||'').replace(/\r\n?/g,'\n').slice(0,262144).split('\n'));
 target.replaceChildren(root);target.classList.add('markdown-body');
}
