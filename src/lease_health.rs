//! Active-lease health, independent of presence and mirror traffic.
//! No Firebird probing without a lease. Cooldown is monotonic and bounded.
use std::time::{Duration,Instant};

#[derive(Clone,Copy)]
pub enum Channel { Production, Live, Persist, Schedule, ScheduleRead }

#[derive(Clone,Copy,Default)]
struct Streak { first:Option<Instant>, count:u32 }
impl Streak {
 fn observe(&mut self,ok:bool,now:Instant){
  if ok{*self=Self::default()}else{
   self.first.get_or_insert(now);
   self.count=self.count.saturating_add(1);
  }
 }
 fn unhealthy(&self,now:Instant,seconds:u64)->bool{
  self.count>=3&&self.first.is_some_and(|t|now.saturating_duration_since(t)>=Duration::from_secs(seconds))
 }
}
#[derive(Default)]
pub struct LeaseHealth {
 last_yield:Option<&'static str>, epoch:u64, streaks:[Streak;5], cooldown_until:Option<Instant>,
 yields:u32, healthy_since:Option<Instant>,
}
impl LeaseHealth {
 pub fn set_epoch(&mut self,epoch:u64,now:Instant){
  if self.epoch!=epoch{
   if epoch!=0{self.last_yield=None;}
   self.epoch=epoch;
   self.streaks=[Streak::default();5];
   self.healthy_since=None;
   if epoch!=0{self.cooldown_until=None;self.healthy_since=Some(now)}
  }
 }
 pub fn observe(&mut self,epoch:u64,channel:Channel,ok:bool,now:Instant){
  if epoch==0||epoch!=self.epoch{return}
  self.streaks[channel as usize].observe(ok,now);
  if self.streaks[..3].iter().any(|s|s.count!=0){self.healthy_since=None}
  else if matches!(channel,Channel::Production){
   let since=*self.healthy_since.get_or_insert(now);
   if now.saturating_duration_since(since)>=Duration::from_secs(120){self.yields=0}
  }
 }
 pub fn reason(&self,now:Instant)->Option<&'static str>{
  if self.epoch==0{return None}
  for (i,(seconds,reason)) in [(15,"FIREBIRD_FAILED"),(60,"LIVE_SYNC_FAILED"),(60,"PERSIST_SYNC_FAILED")].into_iter().enumerate(){
   if self.streaks[i].unhealthy(now,seconds){return Some(reason)}
  }
  None
 }
 // Schedule failures keep their normal bounded retry cadence. They must
 // never suspend a healthy production reader or reset its recovery timer.
 pub fn reported_mode(&self,mode:&'static str,now:Instant)->&'static str{
  if mode=="COOLDOWN"{return self.last_yield.unwrap_or(mode)}
  if mode=="ACTIVE" && self.epoch!=0{
   if self.streaks[Channel::ScheduleRead as usize].unhealthy(now,90){return "ACTIVE_SCHEDULE_READ_ERR"}
   if self.streaks[Channel::Schedule as usize].unhealthy(now,90){return "ACTIVE_SCHEDULE_SYNC_ERR"}
  }
  mode
 }
 pub fn yield_now(&mut self,now:Instant)->Option<(&'static str,u64)>{
  let reason=self.reason(now)?;
  let seconds=(90u64<<self.yields.min(3)).min(600);
  self.yields=self.yields.saturating_add(1);
  self.last_yield=Some(reason);
  self.set_epoch(0,now);
  self.cooldown_until=Some(now+Duration::from_secs(seconds));
  Some((reason,seconds))
 }
 pub fn cooldown(&self,now:Instant)->Option<u64>{
  self.cooldown_until.filter(|t|*t>now).map(|t|t.saturating_duration_since(now).as_secs().max(1))
 }
}

#[cfg(test)]
mod tests{
 use super::*;
 #[test]fn persistent_failure_yields_and_stale_epoch_is_ignored(){
  let t=Instant::now();let mut h=LeaseHealth::default();h.set_epoch(7,t);
  h.observe(7,Channel::Production,false,t);
  h.observe(7,Channel::Production,false,t+Duration::from_secs(5));
  h.observe(7,Channel::Production,false,t+Duration::from_secs(15));
  assert_eq!(h.yield_now(t+Duration::from_secs(15)),Some(("FIREBIRD_FAILED",90)));
  assert_eq!(h.reported_mode("COOLDOWN",t+Duration::from_secs(16)),"FIREBIRD_FAILED");
  assert_eq!(h.cooldown(t+Duration::from_secs(16)),Some(89));
  assert_eq!(h.cooldown(t+Duration::from_secs(105)),None);
  h.set_epoch(8,t+Duration::from_secs(105));
  h.observe(7,Channel::Production,false,t+Duration::from_secs(200));
  assert_eq!(h.reason(t+Duration::from_secs(200)),None);
 }
 #[test]fn schedule_failure_does_not_stop_production(){
  let t=Instant::now();
  for (ch,label) in [(Channel::Schedule,"ACTIVE_SCHEDULE_SYNC_ERR"),(Channel::ScheduleRead,"ACTIVE_SCHEDULE_READ_ERR")]{
   let mut h=LeaseHealth::default();h.set_epoch(1,t);
   for n in [0,45,90]{
    let now=t+Duration::from_secs(n);
    h.observe(1,ch,false,now);h.observe(1,Channel::Production,true,now);
   }
   let now=t+Duration::from_secs(90);
   assert_eq!(h.reported_mode("ACTIVE",now),label);
   assert!(label.len()<=24);
   assert_eq!(h.yield_now(now),None);
   h.observe(1,ch,true,now);
   assert_eq!(h.reported_mode("ACTIVE",now),"ACTIVE");
  }
 }
 #[test]fn transient_failure_clears_and_upload_channels_are_independent(){
  let t=Instant::now();let mut h=LeaseHealth::default();h.set_epoch(1,t);
  for n in [0,30,60]{
   let now=t+Duration::from_secs(n);h.observe(1,Channel::Persist,false,now);h.observe(1,Channel::Live,true,now);
  }
  assert_eq!(h.reason(t+Duration::from_secs(60)),Some("PERSIST_SYNC_FAILED"));
  h.observe(1,Channel::Persist,true,t+Duration::from_secs(61));
  assert_eq!(h.reason(t+Duration::from_secs(61)),None);
 }
 #[test]fn failed_recovery_backs_off_and_stable_recovery_resets(){
  let t=Instant::now();let mut h=LeaseHealth::default();
  for (epoch,offset,delay) in [(1,0,90),(2,120,180)]{
   let start=t+Duration::from_secs(offset);h.set_epoch(epoch,start);
   for n in [0,5,15]{h.observe(epoch,Channel::Production,false,start+Duration::from_secs(n))}
   assert_eq!(h.yield_now(start+Duration::from_secs(15)),Some(("FIREBIRD_FAILED",delay)));
  }
  let start=t+Duration::from_secs(400);h.set_epoch(3,start);
  h.observe(3,Channel::Production,true,start+Duration::from_secs(120));
  for n in [121,126,136]{h.observe(3,Channel::Production,false,start+Duration::from_secs(n))}
  assert_eq!(h.yield_now(start+Duration::from_secs(136)),Some(("FIREBIRD_FAILED",90)));
 }
}
