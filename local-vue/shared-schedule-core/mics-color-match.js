// Shared color matching for the MICS web UI and Worker. No database writes.
// Bump whenever resolver semantics change to invalidate persisted classifications.
export const COLOR_RESOLVER_VERSION=3;
export const normalizeColorText=value=>String(value??'').normalize('NFKC').replace(/[\u200B-\u200D\uFEFF]/g,'').replace(/\s+/g,'').toUpperCase()
const asciiWord=/^[A-Z0-9][A-Z0-9-]*$/
const compiledColorRulesCache=new WeakMap()
function compileRuleRegex(token){
 if(!asciiWord.test(token)||token.length===1)return null
 const pattern=token.split('').join('\\s*')
 return new RegExp('(?:^|[^A-Z0-9])'+pattern+'(?=$|[^A-Z0-9])')
}
export function buildColorRules(groups=[],fallback=[]){
 const useCache=Array.isArray(groups)&&(!Array.isArray(fallback)||fallback.length===0)
 if(useCache&&compiledColorRulesCache.has(groups))return compiledColorRulesCache.get(groups)
 const rules=[]
 const add=(g,priority)=>{
  const label=String(g?.canonical??g?.label??'').trim()
  if(!normalizeColorText(label))return
  const key=normalizeColorText(label)
  for(const raw of [label,...(Array.isArray(g.aliases)?g.aliases:[])]){
   const alias=String(raw??'').trim(),token=normalizeColorText(alias)
   if(token)rules.push({key,label,alias,token,priority,regex:compileRuleRegex(token)})
  }
 }
 for(const g of Array.isArray(groups)?groups:[])add(g,0)
 for(const g of Array.isArray(fallback)?fallback:[])add(g,1)
 rules.sort((a,b)=>b.token.length-a.token.length||a.priority-b.priority)
 if(useCache)compiledColorRulesCache.set(groups,rules)
 return rules
}
function containsColor(value,rule,explicit){
 const text=normalizeColorText(value)
 if(!text)return false
 if(text===rule.token)return true
 if(!asciiWord.test(rule.token))return text.includes(rule.token)
 if(rule.token.length===1)return false
 // Keep word boundaries for ASCII tokens while tolerating spaces inside aliases.
 const source=String(value??'').normalize('NFKC').replace(/[\u200B-\u200D\uFEFF]/g,'').toUpperCase()
 const re=rule.regex||compileRuleRegex(rule.token)
 return re?re.test(source):false
}
export function resolveColorRule(row,rules){
 const raw=String(row?.color??'').trim(), product=String(row?.product_name??'')
 const mats=Array.isArray(row?.material_names)?row.material_names:Array.isArray(row?.material_details)?row.material_details.map(d=>d?.name):[]
 let matMatch=null
 for(const m of mats){
  const s=String(m??'').trim()
  if(!s)continue
  matMatch=rules.find(r=>r.token===normalizeColorText(s))||rules.find(r=>containsColor(s,r,true))
  if(matMatch)break
 }
 // Recognized explicit color and product color take precedence over resin aliases.
 // Base resin can be shared by black (with masterbatch) and clear (without it).
 // Unrecognized explicit values retain the existing product/material fallback.
 const exact=raw&&rules.find(r=>r.token===normalizeColorText(raw))
 const match=exact||(raw&&rules.find(r=>containsColor(raw,r,true)))||rules.find(r=>containsColor(product,r,false))||matMatch
 if(match)return {...match,recognized:true}
 const key=normalizeColorText(raw)
 return key?{key,label:raw,alias:raw,recognized:false}:null
}
export function resolveAliasColor(row,groups){
 return resolveColorRule(row,buildColorRules(groups))?.label||''
}
