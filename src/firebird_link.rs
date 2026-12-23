//! Single owner of the active agent's Firebird attachment.
//! A retained attachment never means a retained transaction.
use rsfbclient::{FbError,FromRow,IntoParams,Queryable,SimpleConnection,SimpleTransaction};
use rsfbclient::prelude::{TrDataAccessMode,TrIsolationLevel,TrLockResolution,TrRecordVersion,TransactionConfiguration};
use std::{collections::hash_map::RandomState, fmt, hash::{BuildHasher,Hasher}, sync::OnceLock, time::{Duration,Instant}};

pub(crate) use crate::firebird_telemetry::{Event,Mode,Role,TransactionOutcome};
impl Mode {
    pub(crate) fn from_ini(raw: &str) -> Self {
        if raw.is_empty() || raw.eq_ignore_ascii_case("persistent") { Self::Persistent } else { Self::Fresh }
    }
}
static OBSERVER: OnceLock<fn(&[Event])> = OnceLock::new();
pub(crate) fn register_observer(observer: fn(&[Event])) {
    let _ = OBSERVER.set(observer);
}
pub(crate) fn observe(events: &[Event]) {
    if let Some(observer) = OBSERVER.get() {
        observer(events);
    }
}
pub(crate) fn record_cache(hit: bool) {
    observe(&[Event::Cache { hit }]);
}

#[derive(Debug)]
pub(crate) enum PollError {
    Fenced,
    Backoff,
    Failed(String),
}
impl fmt::Display for PollError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Fenced => f.write_str("LEASE_LOST"),
            Self::Backoff => f.write_str("FIREBIRD_RECONNECT_BACKOFF"),
            Self::Failed(err) => f.write_str(err),
        }
    }
}

// Never infer a recoverable SQL error from its localized message. Keep the
// pinned driver's error category through the read. Other may represent a
// protocol/decode failure; IO may represent a broken wire connection.
#[derive(Debug)]
pub(crate) struct ReadProblem {
    detail: String,
    rollback_can_reuse: bool,
}
impl From<FbError> for ReadProblem {
    fn from(err: FbError) -> Self {
        Self {
            rollback_can_reuse: matches!(&err, FbError::Sql { .. }),
            detail: err.to_string(),
        }
    }
}
// Only call these conversions for local input/data validation, not errors
// returned by the driver (otherwise its category would be lost).
impl From<String> for ReadProblem {
    fn from(detail: String) -> Self { Self { detail, rollback_can_reuse: true } }
}
impl From<&str> for ReadProblem {
    fn from(detail: &str) -> Self { detail.to_owned().into() }
}
impl ReadProblem {
    pub(crate) fn with_context(err: FbError, context: &str) -> Self {
        let mut issue = Self::from(err);
        issue.detail = format!("{context} {}", issue.detail);
        issue
    }
}

// Reuse on a read error requires both a known SQL/validation failure and a
// successfully completed non-retaining rollback. All other transaction
// failures leave the state uncertain and force a reconnect.
#[derive(Debug)]
pub(crate) struct ReadFailure {
    detail: String,
    reusable: bool,
}
impl ReadFailure {
    fn uncertain(detail: impl Into<String>) -> Self {
        Self { detail: detail.into(), reusable: false }
    }
    fn after_rollback(issue: ReadProblem) -> Self {
        Self { detail: issue.detail, reusable: issue.rollback_can_reuse }
    }
}

// A bounded downward jitter keeps every client below 60 seconds while
// preventing identical retry schedules, including at the ceiling. It never
// changes the application's poll deadlines or starts an extra query.
fn reconnect_delay(failures: u32, entropy: u64) -> Duration {
    let ceiling_ms = (5_000u64 << failures.saturating_sub(1).min(4)).min(60_000);
    let spread = ceiling_ms / 5;
    Duration::from_millis(ceiling_ms - spread + entropy % (spread + 1))
}
fn reconnect_entropy() -> u64 {
    let mut state = RandomState::new().build_hasher();
    state.write_u8(0);
    state.finish()
}

pub(crate) struct Link<C> {
    mode: Mode,
    inner: Option<C>,
    epoch: Option<u64>,
    failures: u32,
    retry_at: Option<Instant>,
    opened: bool,
    reconnect_pending: bool,
}
impl<C> Link<C> {
    pub(crate) fn new(mode: Mode) -> Self {
        observe(&[Event::Mode(mode),Event::Role(Role::Standby)]);
        Self { mode, inner: None, epoch: None, failures: 0, retry_at: None, opened: false, reconnect_pending: false }
    }

    fn close(&mut self) {
        if let Some(conn) = self.inner.take() {
            drop(conn);
            observe(&[Event::Closed]);
        }
    }

    pub(crate) fn release(&mut self) {
        self.close();
        self.retry_at = None;
        self.failures = 0;
        self.opened = false;
        self.reconnect_pending = false;
        if self.epoch.take().is_some() {
            observe(&[Event::Role(Role::Standby)]);
        }
    }

    pub(crate) fn set_epoch(&mut self, epoch: u64) {
        if epoch == 0 {
            self.release();
        } else if self.epoch != Some(epoch) {
            self.release();
            self.epoch = Some(epoch);
            observe(&[Event::Role(Role::Active)]);
        }
    }

    fn failed(&mut self, at: Instant) {
        self.close();
        if matches!(self.mode,Mode::Persistent) && self.opened { self.reconnect_pending = true; }
        if matches!(self.mode,Mode::Persistent) {
            // No immediate redial or detached work. The main loop keeps its
            // existing poll cadence; failures bound only attachment attempts.
            self.failures = self.failures.saturating_add(1);
            self.retry_at = Some(at + reconnect_delay(self.failures,reconnect_entropy()));
        }
    }

    pub(crate) fn run<T>(
        &mut self,
        epoch: u64,
        mut authorized: impl FnMut() -> bool,
        clock: impl Fn() -> Instant,
        open: impl FnOnce() -> Result<C, FbError>,
        read: impl FnOnce(&mut C) -> Result<T, ReadFailure>,
    ) -> Result<T, PollError> {
        if epoch == 0 || !authorized() {
            self.release();
            return Err(PollError::Fenced);
        }
        self.set_epoch(epoch);
        if self.retry_at.is_some_and(|at| clock() < at) {
            return Err(PollError::Backoff);
        }

        if self.inner.is_none() {
            let open_started=clock();
            match open() {
                Ok(conn) => {
                    observe(&[Event::Opened { reconnect: self.reconnect_pending, elapsed: clock().saturating_duration_since(open_started) }]);
                    self.opened = true;
                    self.reconnect_pending = false;
                    self.inner = Some(conn);
                }
                Err(err) => {
                    observe(&[Event::OpenFailed { timeout: timed_out(&err), elapsed: clock().saturating_duration_since(open_started) }]);
                    if !authorized() {
                        self.release();
                        return Err(PollError::Fenced);
                    }
                    self.failed(clock());
                    return Err(PollError::Failed(err.to_string()));
                }
            }
        }

        // Authentication/dialog negotiation may outlive the grant even if
        // no statement was sent. The consuming transaction is closed before
        // this method returns any publishable data.
        if !authorized() {
            self.release();
            return Err(PollError::Fenced);
        }
        let result = read(self.inner.as_mut().expect("opened Firebird attachment"));
        if !authorized() {
            self.release();
            return Err(PollError::Fenced);
        }

        match result {
            Ok(value) => {
                self.failures = 0;
                self.retry_at = None;
                if matches!(self.mode,Mode::Fresh) { self.close(); }
                Ok(value)
            }
            Err(err) => {
                if err.reusable {
                    self.failures = 0;
                    self.retry_at = None;
                    if matches!(self.mode, Mode::Fresh) { self.close(); }
                } else {
                    self.failed(clock());
                }
                Err(PollError::Failed(err.detail))
            }
        }
    }
}
impl<C> Drop for Link<C> {
    fn drop(&mut self) { self.release(); }
}

fn timed_out(err: &FbError) -> bool {
    matches!(err,FbError::Io(e) if e.kind()==std::io::ErrorKind::TimedOut)
}
pub(crate) fn query<Q: Queryable, P: IntoParams, R: FromRow + 'static>(
    db: &mut Q, sql: &str, params: P,
) -> Result<Vec<R>, FbError> {
    let start = Instant::now();
    let result = db.query(sql, params); // Iterator is fully consumed before returning.
    observe(&[Event::Sql { elapsed: start.elapsed(), ok: result.is_ok(),
        timeout: result.as_ref().err().is_some_and(timed_out) }]);
    result
}

pub(crate) fn transaction<T>(
    db: &mut SimpleConnection, read: impl FnOnce(&mut SimpleTransaction<'_>) -> Result<T,ReadProblem>,
) -> Result<T,ReadFailure> {
    let settings = TransactionConfiguration {
        data_access: TrDataAccessMode::ReadOnly,
        // Preserve the former 0.29 default record-version mode explicitly:
        // READ COMMITTED NO RECORD_VERSION NO WAIT.
        isolation: TrIsolationLevel::ReadCommited(TrRecordVersion::NoRecordVersion),
        lock_resolution: TrLockResolution::NoWait,
    };
    let started=Instant::now();
    let mut tx = match SimpleTransaction::new(db, settings) {
        Ok(tx) => tx,
        Err(err) => {
            observe(&[Event::Transaction { outcome: TransactionOutcome::BeginFailed, elapsed: started.elapsed(), timeout: timed_out(&err) }]);
            return Err(ReadFailure::uncertain(err.to_string()));
        }
    };
    match read(&mut tx) {
        Ok(value) => match tx.commit() {
            Ok(()) => {
                observe(&[Event::Transaction { outcome: TransactionOutcome::Committed, elapsed: started.elapsed(), timeout: false }]);
                Ok(value)
            },
            Err(err) => {
                observe(&[Event::Transaction { outcome: TransactionOutcome::CommitFailed, elapsed: started.elapsed(), timeout: timed_out(&err) }]);
                Err(ReadFailure::uncertain(err.to_string()))
            },
        },
        Err(issue) => match tx.rollback() {
            Ok(()) => {
                observe(&[Event::Transaction { outcome: TransactionOutcome::RolledBack, elapsed: started.elapsed(), timeout: false }]);
                Err(ReadFailure::after_rollback(issue))
            },
            Err(rollback) => {
                // A failed rollback must never leave a reusable attachment.
                observe(&[Event::Transaction { outcome: TransactionOutcome::RollbackFailed, elapsed: started.elapsed(), timeout: timed_out(&rollback) }]);
                Err(ReadFailure::uncertain(format!("FIREBIRD_ROLLBACK_FAILED {rollback}")))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, rc::Rc};

    struct Fake(Rc<Cell<u32>>);
    impl Drop for Fake { fn drop(&mut self) { self.0.set(self.0.get()+1); } }

    #[test]
    fn ini_defaults_to_persistent_with_explicit_fresh_fallback() {
        assert!(matches!(Mode::from_ini(""),Mode::Persistent));
        assert!(matches!(Mode::from_ini("fresh"),Mode::Fresh));
        assert!(matches!(Mode::from_ini("typo"),Mode::Fresh));
        assert!(matches!(Mode::from_ini("Persistent"),Mode::Persistent));
    }

    #[test]
    fn healthy_360_poll_cycles_open_one_attachment_vs_360_and_return_current_results() {
        for (mode, expected) in [(Mode::Fresh,360),(Mode::Persistent,1)] {
            let closed=Rc::new(Cell::new(0));
            let mut link=Link::new(mode);
            let mut opens=0;
            let start=Instant::now();
            let version=Cell::new(0);
            for i in 0..360 {
                version.set(i);
                let result=link.run(1,||true,||start+Duration::from_secs(i*10),
                    ||{opens+=1;Ok(Fake(closed.clone()))},|_|Ok(version.get()));
                assert_eq!(result.unwrap(),i);
            }
            link.release();
            assert_eq!(opens,expected);
            assert_eq!(closed.get(),expected);
        }
    }

    #[test]
    fn discards_results_after_lease_loss_during_query_and_drops_attachment() {
        let closed=Rc::new(Cell::new(0));
        let valid=Cell::new(true);
        let mut link=Link::new(Mode::Persistent);
        let result=link.run(18,||valid.get(),Instant::now,||Ok(Fake(closed.clone())),|_|{
            valid.set(false);Ok("must never reach local or cloud output")
        });
        assert!(matches!(result,Err(PollError::Fenced)));
        assert_eq!(closed.get(),1);
    }

    #[test]
    fn an_expired_grant_after_attachment_never_starts_sql() {
        let closed=Rc::new(Cell::new(0));
        let valid=Cell::new(true);
        let mut link=Link::new(Mode::Persistent);
        let result=link.run(18,||valid.get(),Instant::now,
            ||{valid.set(false);Ok(Fake(closed.clone()))},
            |_| -> Result<(),ReadFailure> {panic!("SQL under lost grant")});
        assert!(matches!(result,Err(PollError::Fenced)));
        assert_eq!(closed.get(),1);
    }

    #[test]
    fn persistent_reconnect_is_bounded_and_success_resets_backoff() {
        let start=Instant::now();
        let closed=Rc::new(Cell::new(0));
        let mut link=Link::new(Mode::Persistent);
        let open=||Ok(Fake(closed.clone()));
        let broken=||Err(FbError::from("offline"));
        let ok=|_: &mut Fake|Ok(());
        assert!(matches!(link.run(9,||true,||start,open,|_|Err::<(),_>(ReadFailure::uncertain("broken"))),Err(PollError::Failed(_))));
        let retry1=link.retry_at.unwrap();
        assert!((Duration::from_secs(4)..=Duration::from_secs(5)).contains(&retry1.duration_since(start)));
        assert!(matches!(link.run(9,||true,||retry1-Duration::from_millis(1),||panic!("early dial"),ok),Err(PollError::Backoff)));
        assert!(matches!(link.run(9,||true,||retry1,broken,ok),Err(PollError::Failed(_))));
        let retry2=link.retry_at.unwrap();
        assert!((Duration::from_secs(8)..=Duration::from_secs(10)).contains(&retry2.duration_since(retry1)));
        assert!(matches!(link.run(9,||true,||retry2-Duration::from_millis(1),||panic!("early dial"),ok),Err(PollError::Backoff)));
        assert!(link.run(9,||true,||retry2,open,ok).is_ok());
        assert_eq!(closed.get(),1);
        assert!(matches!(link.run(9,||true,||retry2,||panic!("reuse"),|_|Err::<(),_>(ReadFailure::uncertain("broken"))),Err(PollError::Failed(_))));
        let reset=link.retry_at.unwrap();
        assert!((Duration::from_secs(4)..=Duration::from_secs(5)).contains(&reset.duration_since(retry2)));
        assert!(link.run(9,||true,||reset,open,ok).is_ok());
    }

    #[test]
    fn safely_rolled_back_server_sql_error_retains_persistent_attachment() {
        let closed=Rc::new(Cell::new(0));
        let mut link=Link::new(Mode::Persistent);
        let open=||Ok(Fake(closed.clone()));
        let now=Instant::now();
        let sql = FbError::Sql { msg: "synthetic bad optional column".into(), code: -206 };
        assert!(matches!(link.run(1,||true,||now,open,|_|
            Err::<(),_>(ReadFailure::after_rollback(sql.into()))),Err(PollError::Failed(_))));
        assert!(link.run(1,||true,||now,||panic!("unnecessary redial"),|_|Ok(())).is_ok());
        assert_eq!(closed.get(),0);
    }

    #[test]
    fn uncertain_background_failure_invalidates_and_backs_off() {
        let closed=Rc::new(Cell::new(0));
        let mut link=Link::new(Mode::Persistent);
        let open=||Ok(Fake(closed.clone()));
        let now=Instant::now();
        let protocol = FbError::Other("synthetic protocol failure".into());
        assert!(matches!(link.run(1,||true,||now,open,|_|
            Err::<(),_>(ReadFailure::after_rollback(protocol.into()))),Err(PollError::Failed(_))));
        assert_eq!(closed.get(),1);
        let retry=link.retry_at.unwrap();
        assert!(matches!(link.run(1,||true,||retry-Duration::from_millis(1),||panic!("early dial"),|_|Ok(())),Err(PollError::Backoff)));
        assert!(link.run(1,||true,||retry,open,|_|Ok(())).is_ok());
        assert!(!ReadProblem::from(FbError::Io(std::io::Error::from(std::io::ErrorKind::ConnectionReset))).rollback_can_reuse);
    }

    #[test]
    fn backoff_ceiling_does_not_add_queries_or_early_dials() {
        let mut link=Link::<Fake>::new(Mode::Persistent);
        let mut now=Instant::now();
        let mut attempts=0;
        for delay in [5, 10, 20, 40, 60, 60, 60] {
            assert!(matches!(link.run(1,||true,||now,||{
                attempts+=1;Err(FbError::from("offline"))
            },|_| -> Result<(),ReadFailure>{panic!("SQL during outage")}),Err(PollError::Failed(_))));
            let retry=link.retry_at.unwrap();
            let ceiling=Duration::from_secs(delay);
            assert!((ceiling-ceiling/5..=ceiling).contains(&retry.duration_since(now)));
            assert!(matches!(link.run(1,||true,||retry-Duration::from_millis(1),||panic!("early dial"),|_|Ok(())),Err(PollError::Backoff)));
            now=retry;
        }
        assert_eq!(attempts,7);
    }

    #[test]
    fn jitter_varies_even_at_sixty_second_cap() {
        for (attempt, ceiling) in [(1,5_000),(2,10_000),(3,20_000),(4,40_000),(5,60_000),(100,60_000)] {
            assert_eq!(reconnect_delay(attempt,0),Duration::from_millis(ceiling*4/5));
            assert_eq!(reconnect_delay(attempt,ceiling/5),Duration::from_millis(ceiling));
        }
    }

    #[test]
    fn virtual_network_outages_recover_without_extra_or_stale_reads() {
        for outage in [10u64,60,300] {
            let mut link=Link::new(Mode::Persistent);
            let drops=Rc::new(Cell::new(0));
            let start=Instant::now();
            let polls=Cell::new(0);
            let dials=Cell::new(0);
            let restored=10+outage;
            let mut first_recovery=None;
            for sec in (0..=restored+80).step_by(10) {
                let at=start+Duration::from_secs(sec);
                let connected=sec==0 || sec>=restored;
                let result=link.run(1,||true,||at,||{
                    dials.set(dials.get()+1);
                    if connected {Ok(Fake(drops.clone()))}else{Err(FbError::from("synthetic offline"))}
                },|_|{
                    polls.set(polls.get()+1);
                    if connected {Ok(sec)}else{
                        // Simulate a dead socket/failed rollback at the
                        // first offline read; this is not a real TCP timeout.
                        Err(ReadFailure::uncertain("synthetic network loss"))
                    }
                });
                match result{
                    Ok(sample)=>{
                        assert!(connected);
                        assert_eq!(sample,sec); // never return a stale snapshot
                        if sec>=restored && first_recovery.is_none(){first_recovery=Some(sec);}
                    }
                    Err(PollError::Backoff|PollError::Failed(_))=>{}
                    Err(PollError::Fenced)=>panic!("valid synthetic lease unexpectedly fenced"),
                }
            }
            assert!(first_recovery.is_some_and(|first|first>=restored&&first<=restored+70));
            assert!(polls.get()<=((restored+80)/10+1));
            assert!(dials.get()<=((restored+80)/10+1));
            assert_eq!(drops.get(),1); // first connection was invalidated
        }
    }

    #[test]
    fn process_restart_or_explicit_fresh_configuration_does_not_reuse_old_attachment() {
        let drops=Rc::new(Cell::new(0));
        {
            let mut old=Link::new(Mode::Persistent);
            assert!(old.run(1,||true,Instant::now,||Ok(Fake(drops.clone())),|_|Ok(())).is_ok());
        } // simulate Core restart/config reload through its actual Drop path
        assert_eq!(drops.get(),1);
        let mut fresh=Link::new(Mode::from_ini("fresh"));
        for _ in 0..2{
            assert!(fresh.run(2,||true,Instant::now,||Ok(Fake(drops.clone())),|_|Ok(())).is_ok());
        }
        assert_eq!(drops.get(),3);
        let timeout=FbError::Io(std::io::Error::from(std::io::ErrorKind::TimedOut));
        assert!(timed_out(&timeout));
        assert!(!ReadFailure::after_rollback(timeout.into()).reusable);
    }

    #[test]
    fn virtual_twenty_four_hour_poll_and_failover_never_publish_stale_epoch() {
        let mut a=Link::new(Mode::Persistent);
        let mut b=Link::new(Mode::Persistent);
        let drops=Rc::new(Cell::new(0));
        let owner=Cell::new(1u64);
        let start=Instant::now();
        let mut opens=0;
        for i in 0..8640u64 { // exactly 24 hours of virtual ticks, not wall time
            let time=start+Duration::from_secs(i*10);
            if i==4320 {
                // A's read loses authorization while in progress. B can
                // begin only after A’s synthetic in-flight read returns/fences.
                assert!(matches!(a.run(1,||owner.get()==1,||time,||panic!("unnecessary redial"),|_| {
                    owner.set(2);Ok("old result")
                }),Err(PollError::Fenced)));
                assert_eq!(drops.get(),1);
            }
            if owner.get()==1 {
                assert_eq!(a.run(1,||owner.get()==1,||time,||{opens+=1;Ok(Fake(drops.clone()))},|_|Ok(i)).unwrap(),i);
                assert!(matches!(b.run(2,||owner.get()==2,||time,||panic!("standby attachment"),|_|Ok(i)),Err(PollError::Fenced)));
            } else {
                assert_eq!(b.run(2,||owner.get()==2,||time,||{opens+=1;Ok(Fake(drops.clone()))},|_|Ok(i)).unwrap(),i);
                assert!(matches!(a.run(1,||owner.get()==1,||time,||panic!("stale attachment"),|_|Ok(i)),Err(PollError::Fenced)));
            }
        }
        a.release();b.release();
        assert_eq!(opens,2);
        assert_eq!(drops.get(),2);
    }

    // Requires the explicitly disposable fixture documented in the audit.
    // The only database writes in this test target that fixed loopback fixture.
    #[cfg(unix)]
    #[test]
    #[ignore = "requires disposable Firebird 3 fixture; never use production"]
    fn loopback_transaction_lifecycle() {
        use rsfbclient::Execute;
        const DB:&str="/tmp/m36/fixture/opt36-test.fdb";
        assert_eq!(std::env::var("MICS_OPT36_DISPOSABLE").as_deref(),Ok(DB));
        fn attach()->Result<SimpleConnection,FbError>{
            let mut b=rsfbclient::builder_pure_rust();
            b.host("127.0.0.1").port(31366).db_name(DB).user("SYSDBA").pass("synthetic_test_only");
            b.connect().map(Into::into)
        }
        let mut writer=attach().expect("disposable writer attachment");
        for (mode,label,expected_opens) in [(Mode::Fresh,"fresh",6),(Mode::Persistent,"persistent",1)] {
        let mut link=Link::new(mode);
        let mut open_calls=0;
        let mut previous_transaction=None;
        let mut previous_attachment=None;
        let mut elapsed=Duration::ZERO;
        for value in [1i64,2,5,3,0,10] {
            let mut writer_tx=SimpleTransaction::new(&mut writer,TransactionConfiguration::default()).unwrap();
            writer_tx.execute("UPDATE OPT36_PROBE SET VALUE_N=? WHERE ID=1",(value,)).unwrap();
            writer_tx.commit().unwrap();
            let start=Instant::now();
            let (observed,tx_id,attachment)=link.run(1,||true,Instant::now,||{
                open_calls+=1;attach()
            },|db|transaction(db,|tx|{
                let [(observed,)]=query::<_,_,(i64,)>(tx,"SELECT VALUE_N FROM OPT36_PROBE WHERE ID=1",())?.try_into()
                    .map_err(|_|"expected one mock row")?;
                let [(tx_id,attachment,readonly,lock_timeout,isolation)]=query::<_,_,(i64,i64,i64,i64,i64)>(tx,
                    "SELECT MON$TRANSACTION_ID, MON$ATTACHMENT_ID, MON$READ_ONLY, MON$LOCK_TIMEOUT, MON$ISOLATION_MODE FROM MON$TRANSACTIONS WHERE MON$TRANSACTION_ID=CURRENT_TRANSACTION",
                    ())?.try_into().map_err(|_|"expected transaction metadata")?;
                assert_eq!((readonly,lock_timeout,isolation),(1,0,3));
                Ok((observed,tx_id,attachment))
            })).unwrap();
            elapsed+=start.elapsed();
            assert_eq!(observed,value);
            if let Some(old)=previous_attachment.replace(attachment) {
                assert_eq!(old==attachment,matches!(mode,Mode::Persistent));
            }
            assert_ne!(previous_transaction.replace(tx_id),Some(tx_id));
            let [(active,)]=transaction(&mut writer,|observer|
                query::<_,_,(i64,)>(observer,"SELECT COUNT(*) FROM MON$TRANSACTIONS WHERE MON$ATTACHMENT_ID=?",(attachment,))
                    .map_err(ReadProblem::from)
            ).unwrap().try_into().unwrap();
            assert_eq!(active,0,"no idle reader transaction");
        }
        assert_eq!(open_calls,expected_opens);
        if matches!(mode,Mode::Persistent) {
            // A genuine server-side missing table error must end the
            // transaction but not create a second attachment.
            let failed=link.run(1,||true,Instant::now,||panic!("redial before SQL error"),|db|
                transaction(db,|tx| {
                    let _:Vec<(i64,)> = query(tx,"SELECT ID FROM OPT36_NO_SUCH_TABLE",())?;
                    Ok(())
                }));
            assert!(matches!(failed,Err(PollError::Failed(_))));
            let [(attachment,)]=link.run(1,||true,Instant::now,||panic!("redial after safe rollback"),|db|
                transaction(db,|tx| query::<_,_,(i64,)>(tx,"SELECT CURRENT_CONNECTION FROM RDB$DATABASE",()).map_err(ReadProblem::from))
            ).unwrap().try_into().unwrap();
            assert_eq!(previous_attachment,Some(attachment));
        }
        println!("mode={label} opens={open_calls} polls=6 mean_ms={:.3}",elapsed.as_secs_f64()*1000.0/6.0);
        }
    }

    #[test]
    fn standby_and_new_epoch_never_keep_previous_active_attachment() {
        let closed=Rc::new(Cell::new(0));
        let mut link=Link::new(Mode::Persistent);
        let open=||Ok(Fake(closed.clone()));
        let ok=|_: &mut Fake|Ok(());
        assert!(link.run(1,||true,Instant::now,open,ok).is_ok());
        assert!(link.run(2,||true,Instant::now,open,ok).is_ok());
        assert_eq!(closed.get(),1);
        assert!(matches!(link.run(2,||false,Instant::now,||panic!("standby dial"),ok),Err(PollError::Fenced)));
        assert_eq!(closed.get(),2);
    }
}
