//! Conservative pacing for the single lease holder. Measured duration includes
//! connect/auth/query/close. Never increase concurrency or modify Firebird.
use std::time::{Duration,Instant};
pub(crate) fn due(last:Option<Instant>,seconds:u64)->bool{
 last.is_none_or(|at|at.elapsed()>=Duration::from_secs(seconds))
}
pub(crate) struct AdaptivePolling{fast:u64,slow:u64,current:u64,healthy:u8}
impl AdaptivePolling{
 pub(crate) fn new(fast:u64,configured:u64)->Self{
  let fast=fast.clamp(5,20);
  Self{fast,slow:configured.clamp(30,60),current:fast,healthy:0}
 }
 pub(crate) fn production_seconds(&self)->u64{self.current}
 pub(crate) fn set_fast(&mut self,fast:u64){
  let next=fast.clamp(3,60);
  if next==self.fast{return}
  let was_fast=self.current==self.fast;
  self.fast=next;
  if was_fast||self.current<self.fast{self.current=self.fast;}
 }
 pub(crate) fn schedule_seconds(&self,normal:u64)->u64{normal.max(self.current)}
 fn target(&self,elapsed:Duration,ok:bool)->u64{
  if !ok{return 60}
  match elapsed.as_millis(){
   0..=999=>self.fast,
   1000..=1999=>10.max(self.fast),
   2000..=3999=>20.max(self.fast),
   _=>self.slow,
  }
 }
 pub(crate) fn observe_load(&mut self,elapsed:Duration,ok:bool)->bool{
  let target=self.target(elapsed,ok);
  if target>self.current{self.current=target;self.healthy=0;return true}
  if target>=self.current&&target>self.fast{self.healthy=0;}
  false
 }
 pub(crate) fn observe(&mut self,elapsed:Duration,ok:bool)->bool{
  if self.observe_load(elapsed,ok){return true}
  let target=self.target(elapsed,ok);
  if target<self.current&&ok{
   self.healthy=self.healthy.saturating_add(1);
   if self.healthy>=5{
    self.current=target.max(match self.current{31..=60=>30,21..=30=>20,11..=20=>10,_=>self.fast});
    self.healthy=0;return true
   }
  }else{self.healthy=0}
  false
 }
}
#[cfg(test)]
mod tests{
 use super::*;
 #[test] fn load_increases_immediately_and_recovers_gradually(){
  let mut p=AdaptivePolling::new(5,30);
  assert_eq!(p.production_seconds(),5);assert_eq!(p.schedule_seconds(20),20);
   assert!(!p.observe(Duration::from_millis(800),true));assert_eq!(p.production_seconds(),5);
  assert!(p.observe(Duration::from_millis(1350),true));assert_eq!(p.production_seconds(),10);
  assert!(p.observe(Duration::from_millis(2800),true));assert_eq!(p.production_seconds(),20);
  assert!(p.observe(Duration::from_millis(4200),true));assert_eq!(p.production_seconds(),30);
  assert!(p.observe(Duration::from_millis(50),false));assert_eq!(p.production_seconds(),60);
  assert_eq!(p.schedule_seconds(20),60);
  for expected in [30,20,10,5]{
   for _ in 0..4{assert!(!p.observe(Duration::from_millis(80),true));}
   assert!(p.observe(Duration::from_millis(80),true));assert_eq!(p.production_seconds(),expected);
  }
 }
 #[test] fn independent_deadlines_and_schedule_cannot_accelerate_recovery(){
  let mut p=AdaptivePolling::new(5,30);
  let at=Instant::now()-Duration::from_secs(6);
  assert!(due(Some(at),p.production_seconds()));assert!(!due(Some(at),p.schedule_seconds(20)));
  p.observe_load(Duration::from_secs(4),true);
  for _ in 0..20{p.observe_load(Duration::from_millis(20),true);}
  assert_eq!(p.production_seconds(),30);
 }
 #[test] fn set_fast_updates_idle_or_clamps_current(){
  let mut p=AdaptivePolling::new(5,30);
  p.set_fast(3);assert_eq!(p.production_seconds(),3);
  p.set_fast(12);assert_eq!(p.production_seconds(),12);
  p.observe_load(Duration::from_secs(4),true);
  assert_eq!(p.production_seconds(),30);
  p.set_fast(5);assert_eq!(p.production_seconds(),30);
 }
}


// Admit background SQL only after a successful production read and while
// production is not due. Use observed task duration plus 500ms headroom.
// A bounded deferral avoids starving schedule/material work forever; a long
// query can still delay the next production read, since SQL is not preemptible.
pub(crate) struct BackgroundBudget{
 estimate:Duration,initial:Duration,deferred:Option<Instant>,max_defer:Duration
}
impl BackgroundBudget{
 pub(crate) fn new(initial_ms:u64,max_defer_seconds:u64)->Self{
  let initial=Duration::from_millis(initial_ms);
  Self{estimate:initial,initial,deferred:None,max_defer:Duration::from_secs(max_defer_seconds)}
 }
 pub(crate) fn reset(&mut self){self.estimate=self.initial;self.deferred=None;}
 pub(crate) fn allow(&mut self,now:Instant,last_production:Option<Instant>,interval:u64,healthy:bool)->bool{
  if !healthy{return false}
  let Some(last)=last_production else{return false};
  let age=now.saturating_duration_since(last);
  let period=Duration::from_secs(interval);
  if age>=period{return false}
  let since=*self.deferred.get_or_insert(now);
  let remaining=period.saturating_sub(age);
  remaining>=self.estimate.saturating_add(Duration::from_millis(500))
   ||(age<=Duration::from_millis(500)&&now.saturating_duration_since(since)>=self.max_defer)
 }
 pub(crate) fn finish(&mut self,elapsed:Duration){
  // Retain a conservative estimate without locking in a single old spike forever.
  self.estimate=elapsed.max(self.estimate.mul_f64(0.75)).max(Duration::from_millis(250));
  self.deferred=None;
 }
}
#[cfg(test)]
mod background_tests{
 use super::*;
 #[test] fn background_never_starts_when_production_is_due_or_failed(){
  let t=Instant::now();let mut b=BackgroundBudget::new(1500,60);
  assert!(!b.allow(t,None,5,true));
  assert!(!b.allow(t,Some(t),5,false));
  assert!(!b.allow(t+Duration::from_secs(5),Some(t),5,true));
  assert!(!b.allow(t+Duration::from_secs(4),Some(t),5,true));
  assert!(b.allow(t+Duration::from_secs(5),Some(t+Duration::from_secs(5)),5,true));
 }
 #[test] fn slow_schedule_is_deferred_without_starving(){
  let t=Instant::now();let mut b=BackgroundBudget::new(1500,60);
  assert!(b.allow(t,Some(t),5,true));b.finish(Duration::from_secs(8));
  assert!(!b.allow(t,Some(t),5,true));
  assert!(!b.allow(t+Duration::from_secs(59),Some(t+Duration::from_secs(59)),5,true));
  assert!(b.allow(t+Duration::from_secs(60),Some(t+Duration::from_secs(60)),5,true));
  b.reset();assert!(b.allow(t,Some(t),5,true));
 }
}
