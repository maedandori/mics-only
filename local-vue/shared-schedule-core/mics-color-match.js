// Shared color matching for the MICS web UI and Worker. No database writes.
export const normalizeColorText=value=>String(value??'').normalize('NFKC').replace(/[\u200B-\u200D\uFEFF]/g,'').replace(/\s+/g,'').toUpperCase()
const asciiWord=/^[A-Z0-9][A-Z0-9-]*$/
export function buildColorRules(groups=[],fallback=[]){
 const rules=[]
 const add=(g,priority)=>{
  const label=String(g?.canonical??g?.label??'').trim()
  if(!normalizeColorText(label))return
  const key=normalizeColorText(label)
  for(const raw of [label,...(Array.isArray(g.aliases)?g.aliases:[])]){
   const alias=String(raw??'').trim(),token=normalizeColorText(alias)
   if(token)rules.push({key,label,alias,token,priority})
  }
 }
 for(const g of Array.isArray(groups)?groups:[])add(g,0)
 for(const g of Array.isArray(fallback)?fallback:[])add(g,1)
 return rules.sort((a,b)=>b.token.length-a.token.length||a.priority-b.priority)
}
function containsColor(value,rule,explicit){
 const text=normalizeColorText(value)
 if(!text)return false
 if(text===rule.token)return true
 if(!asciiWord.test(rule.token))return text.includes(rule.token)
 if(rule.token.length===1)return false
 // Keep word boundaries for ASCII tokens while tolerating spaces inside aliases.
 const source=String(value??'').normalize('NFKC').replace(/[\u200B-\u200D\uFEFF]/g,'').toUpperCase()
 const pattern=rule.token.split('').join('\\s*')
 return new RegExp('(?:^|[^A-Z0-9])'+pattern+'(?=$|[^A-Z0-9])').test(source)
}
export function resolveColorRule(row,rules){
 const raw=String(row?.color??'').trim(), product=String(row?.product_name??'')
 // Exact explicit color, then specific aliases in explicit color, then product name.
 // Prefer saved template aliases over the legacy dictionary for an equal token.
 const exact=raw&&rules.find(r=>r.token===normalizeColorText(raw))
 const match=exact||(raw&&rules.find(r=>containsColor(raw,r,true)))||rules.find(r=>containsColor(product,r,false))
 if(match)return {...match,recognized:true}
 const key=normalizeColorText(raw)
 return key?{key,label:raw,alias:raw,recognized:false}:null
}
export function resolveAliasColor(row,groups){
 return resolveColorRule(row,buildColorRules(groups))?.label||''
}
