import {computed} from './vanilla-runtime.js';
// Target cycle remains independent of the live production forecast.
export function cycleGauge(actual,target){
  const valid=v=>v!==null&&v!==''&&Number.isFinite(Number(v))&&Number(v)>0;
  const a=valid(actual)?Number(actual):null, t=valid(target)?Number(target):null;
  if(t===null)return {actual:a,target:t,angle:null,state:'unknown',color:'#64748b',min:null,max:null,delta:null};
  const min=Math.max(0,t-20),max=t+20;
  const delta=a===null?null:a-t;
  const angle=delta===null?null:Math.max(-90,Math.min(90,delta<0?90*delta/(t-min):90*delta/20));
  const state=delta===null?'unknown':delta<=0?'normal':delta<=10?'warning':'over';
  const color={normal:'#16a34a',warning:'#eab308',over:'#dc2626',unknown:'#64748b'}[state];
  return {actual:a,target:t,angle,state,color,min,max,delta};
}
export const CycleGauge={
  props:['actual','target'],
  setup(props){const g=computed(()=>cycleGauge(props.actual,props.target));return {g,markerPct:computed(()=>g.value.angle===null?null:Math.max(0,Math.min(100,(g.value.angle+90)/180*100))),fmt:v=>v===null?'—':v.toFixed(1),signedDelta:v=>v===null?'—':(v>0?'+':'')+v.toFixed(1)}},
  template:`
  <div class="cycle-gauge" :data-cycle-state="g.state">
    <div class="mics-cycle-title"><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true"><circle cx="12" cy="13" r="8"/><path d="M12 9v4l3 2M9 2h6m-3 0v3m6 1 2-2"/></svg>サイクルタイム</div>
    <div class="mics-cycle-reading">
      <div class="mics-cycle-actual-group">
        <div class="mics-cycle-actual" :style="{color:g.color}">実績 {{ fmt(g.actual) }}s</div>
        <span v-if="g.delta!==null" class="mics-cycle-state" :style="{color:g.color}">{{ signedDelta(g.delta) }}s</span>
      </div>
      <div class="mics-cycle-target">指定 {{ fmt(g.target) }}s</div>
    </div>
    <div v-if="g.target!==null" class="mics-cycle-linear">
      <div class="mics-cycle-track" role="meter" :aria-valuemin="g.min" :aria-valuemax="g.max"
        :aria-valuenow="g.actual===null?undefined:Math.max(g.min,Math.min(g.max,g.actual))"
        :aria-valuetext="g.actual===null?'実績なし':'実績 '+fmt(g.actual)+'秒 / 指定 '+fmt(g.target)+'秒'">
        <span class="mics-cycle-zone mics-cycle-zone-normal"></span>
        <span class="mics-cycle-zone mics-cycle-zone-warning"></span>
        <span class="mics-cycle-zone mics-cycle-zone-over"></span>
        <i v-if="markerPct!==null" class="mics-cycle-marker" :style="{left:markerPct+'%'}" aria-hidden="true"></i>
      </div>
      <div class="mics-cycle-labels" aria-hidden="true"><span>{{ fmt(g.min) }}</span><span>{{ fmt(g.target) }}</span><span>{{ fmt(g.target+10) }}</span><span>{{ fmt(g.max) }}</span></div>
    </div>
    <div v-else class="mics-cycle-missing">指定値なし</div>
  </div>`
};
