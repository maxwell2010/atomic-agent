const fs=require('node:fs'),vm=require('node:vm'),assert=require('node:assert/strict');
class Node {
 constructor(tag,text=''){this.tagName=tag;this.children=[];this._text=text;this.dataset={};this.className='';this.classList={add:(s)=>this.className+=' '+s};}
 set innerHTML(_){throw Error('HTML parsing is forbidden');}
 set textContent(value){this._text=String(value);this.children=[];}get textContent(){return this._text+this.children.map(n=>n.textContent).join('');}
 append(...nodes){for(const node of nodes){if(node.tagName==='#fragment')this.children.push(...node.children);else this.children.push(typeof node==='string'?new Node('#text',node):node);}}
 replaceChildren(...nodes){this.children=[];this._text='';this.append(...nodes);}
 querySelectorAll(selector){const a=[];function visit(n){if(selector==='details[open]'&&n.tagName==='details'&&n.open)a.push(n);for(const c of n.children)visit(c);}visit(this);return a;}
}
const sandbox={document:{createElement:t=>new Node(t),createTextNode:t=>new Node('#text',t),createDocumentFragment:()=>new Node('#fragment')},navigator:{clipboard:{writeText:async()=>{}}},URL};
vm.createContext(sandbox);vm.runInContext(fs.readFileSync(require('node:path').join(__dirname,'../static/markdown.js'),'utf8'),sandbox);
function render(text){const root=new Node('div');sandbox.renderAtomicMarkdown(root,text);return root;}
function find(root,tag){return root.children.flatMap(n=>[...(n.tagName===tag?[n]:[]),...find(n,tag)]);}
const root=render('# Р—Р°РіРѕР»РѕРІРѕРє\n\n**Р–РёСЂРЅС‹Р№** Рё *РєСѓСЂСЃРёРІ*, ~~СЃС‚Р°СЂРѕРµ~~, `x`\n\n- РїРµСЂРІС‹Р№\n- [x] РіРѕС‚РѕРІРѕ\n\n| A | B |\n| --- | --- |\n| 1 | 2 |\n\n```js\nconsole.log("ok");\n```\n\n::: spoiler РџРѕРґСЂРѕР±РЅРѕСЃС‚Рё\nРЎРєСЂС‹С‚С‹Р№ С‚РµРєСЃС‚\n:::\n\n||СЃРµРєСЂРµС‚||');
for(const tag of ['h1','strong','em','del','code','ul','input','table','thead','tbody','pre','button','details'])assert.ok(find(root,tag).length,tag);
assert.equal(find(root,'details').length,2);assert.ok(find(root,'details').every(n=>!n.open));
assert.equal(find(root,'pre')[0].textContent,'console.log("ok");');
const bad=render('<script>alert(1)</script>\n\n<img src=x onerror=alert(1)>\n\n[x](javascript:alert) [x](data:text/html,test) [safe](https://example.com/)');
assert.equal(find(bad,'script').length,0);assert.equal(find(bad,'img').length,0);assert.equal(find(bad,'a').length,1);assert.equal(find(bad,'a')[0].rel,'noopener noreferrer');assert.ok(bad.textContent.includes('<script>'));
const htmlDetails=render('<details>\n<summary>РџРѕРєР°Р·Р°С‚СЊ</summary>\n**РўРµРєСЃС‚**\n</details>');assert.equal(find(htmlDetails,'details').length,1);assert.equal(find(htmlDetails,'strong').length,1);
const hostileTitle=render('::: spoiler <img onerror=alert(1)>\nРўРµРєСЃС‚\n:::');assert.equal(find(hostileTitle,'img').length,0);
const started=performance.now();render('['.repeat(80000));assert.ok(performance.now()-started<5000);
console.log(JSON.stringify({passed:true,checks:['markdown_blocks','inline_format','code_literal','spoilers_closed','raw_html_inert','unsafe_links_inert','safe_links_isolated','bounded_unmatched_input']}));
