//! Single owner of the active agent's Firebird attachment.
//! A retained attachment never means a retained transaction.
use rsfbclient::{FbError,FromRow,IntoParams,Queryable,SimpleConnection,SimpleTransaction};
use rsfbclient::prelude::{TrDataAccessMode,TrIsolationLevel,TrLockResolution,TrRecordVersion,TransactionConfiguration};
use std::{fmt, sync::OnceLock, time::{Duration,Instant}};

pub(crate) use crate::firebird_telemetry::{Event,Mode,Role};
impl Mode {
    pub(crate) fn from_ini(raw: &str) -> Self {
        if raw.eq_ignore_ascii_case("persistent") { Self::Persistent } else { Self::Fresh }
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

    fn failed(&mut self, at: Instant, throttle: bool) {
        self.close();
        if matches!(self.mode,Mode::Persistent) && self.opened { self.reconnect_pending = true; }
        if matches!(self.mode,Mode::Persistent) && throttle {
            // No immediate redial or detached work. The main loop keeps its
            // existing poll cadence; failures bound only attachment attempts.
            self.failures = self.failures.saturating_add(1);
            let seconds = (5u64 << self.failures.saturating_sub(1).min(4)).min(60);
            self.retry_at = Some(at + Duration::from_secs(seconds));
        }
    }

    pub(crate) fn run<T>(
        &mut self,
        epoch: u64,
        apply_read_backoff: bool,
        mut authorized: impl FnMut() -> bool,
        clock: impl Fn() -> Instant,
        open: impl FnOnce() -> Result<C, FbError>,
        read: impl FnOnce(&mut C) -> Result<T, String>,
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
            match open() {
                Ok(conn) => {
                    observe(&[Event::Opened { reconnect: self.reconnect_pending }]);
                    self.opened = true;
                    self.reconnect_pending = false;
                    self.inner = Some(conn);
                }
                Err(err) => {
                    observe(&[Event::OpenFailed { timeout: timed_out(&err) }]);
                    if !authorized() {
                        self.release();
                        return Err(PollError::Fenced);
                    }
                    self.failed(clock(),true);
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
                self.failed(clock(),apply_read_backoff);
                Err(PollError::Failed(err))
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
    db: &mut SimpleConnection, read: impl FnOnce(&mut SimpleTransaction<'_>) -> Result<T,String>,
) -> Result<T,String> {
    let settings = TransactionConfiguration {
        data_access: TrDataAccessMode::ReadOnly,
        // Preserve the former 0.29 default record-version mode explicitly:
        // READ COMMITTED NO RECORD_VERSION NO WAIT.
        isolation: TrIsolationLevel::ReadCommited(TrRecordVersion::NoRecordVersion),
        lock_resolution: TrLockResolution::NoWait,
    };
    let mut tx = match SimpleTransaction::new(db, settings) {
        Ok(tx) => tx,
        Err(err) => {
            observe(&[Event::Transaction { ok: false }]);
            return Err(err.to_string());
        }
    };
    let result = match read(&mut tx) {
        Ok(value) => tx.commit().map(|()| value).map_err(|err| err.to_string()),
        Err(err) => {
            if let Err(rollback) = tx.rollback() {
                // The caller invalidates the attachment on any failure.
                return {
                    observe(&[Event::Transaction { ok: false }]);
                    Err(format!("FIREBIRD_ROLLBACK_FAILED {rollback}"))
                };
            }
            Err(err)
        }
    };
    observe(&[Event::Transaction { ok: result.is_ok() }]);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, rc::Rc};

    struct Fake(Rc<Cell<u32>>);
    impl Drop for Fake { fn drop(&mut self) { self.0.set(self.0.get()+1); } }

    #[test]
    fn ini_has_safe_fresh_default() {
        assert!(matches!(Mode::from_ini(""),Mode::Fresh));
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
                let result=link.run(1,true,||true,||start+Duration::from_secs(i*10),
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
        let result=link.run(18,true,||valid.get(),Instant::now,||Ok(Fake(closed.clone())),|_|{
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
        let result=link.run(18,true,||valid.get(),Instant::now,
            ||{valid.set(false);Ok(Fake(closed.clone()))},
            |_| -> Result<(),String> {panic!("SQL under lost grant")});
        assert!(matches!(result,Err(PollError::Fenced)));
        assert_eq!(closed.get(),1);
    }

    #[test]
    fn persistent_reconnect_is_bounded_and_success_resets_backoff() {
        let start=Instant::now();
        let closed=Rc::new(Cell::new(0));
        let mut link=Link::new(Mode::Persistent);
        let tick=|seconds|move ||start+Duration::from_secs(seconds);
        let open=||Ok(Fake(closed.clone()));
        let broken=||Err(FbError::from("offline"));
        let ok=|_: &mut Fake|Ok(());
        assert!(matches!(link.run(9,true,||true,tick(0),open,|_|Err::<(),_>("broken".into())),Err(PollError::Failed(_))));
        assert!(matches!(link.run(9,true,||true,tick(4),||panic!("early dial"),ok),Err(PollError::Backoff)));
        assert!(matches!(link.run(9,true,||true,tick(5),broken,ok),Err(PollError::Failed(_))));
        assert!(matches!(link.run(9,true,||true,tick(14),||panic!("early dial"),ok),Err(PollError::Backoff)));
        assert!(link.run(9,true,||true,tick(15),open,ok).is_ok());
        assert_eq!(closed.get(),1);
        assert!(matches!(link.run(9,true,||true,tick(16),||panic!("reuse"),|_|Err::<(),_>("broken".into())),Err(PollError::Failed(_))));
        assert!(link.run(9,true,||true,tick(21),open,ok).is_ok());
    }

    #[test]
    fn a_background_sql_error_discards_link_without_delaying_next_realtime_read() {
        let closed=Rc::new(Cell::new(0));
        let mut link=Link::new(Mode::Persistent);
        let open=||Ok(Fake(closed.clone()));
        let now=Instant::now();
        assert!(matches!(link.run(1,false,||true,||now,open,|_|Err::<(),_>("bad optional SQL".into())),Err(PollError::Failed(_))));
        assert!(link.run(1,true,||true,||now,open,|_|Ok(())).is_ok());
        assert_eq!(closed.get(),1);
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
            let (observed,tx_id,attachment)=link.run(1,true,||true,Instant::now,||{
                open_calls+=1;attach()
            },|db|transaction(db,|tx|{
                let [(observed,)]=query::<_,_,(i64,)>(tx,"SELECT VALUE_N FROM OPT36_PROBE WHERE ID=1",()).map_err(|e|e.to_string())?.try_into()
                    .map_err(|_|"expected one mock row")?;
                let [(tx_id,attachment,readonly,lock_timeout,isolation)]=query::<_,_,(i64,i64,i64,i64,i64)>(tx,
                    "SELECT MON$TRANSACTION_ID, MON$ATTACHMENT_ID, MON$READ_ONLY, MON$LOCK_TIMEOUT, MON$ISOLATION_MODE FROM MON$TRANSACTIONS WHERE MON$TRANSACTION_ID=CURRENT_TRANSACTION",
                    ()).map_err(|e|e.to_string())?.try_into().map_err(|_|"expected transaction metadata")?;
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
                    .map_err(|e|e.to_string())
            ).unwrap().try_into().unwrap();
            assert_eq!(active,0,"no idle reader transaction");
        }
        assert_eq!(open_calls,expected_opens);
        println!("mode={label} opens={open_calls} polls=6 mean_ms={:.3}",elapsed.as_secs_f64()*1000.0/6.0);
        }
    }

    #[test]
    fn standby_and_new_epoch_never_keep_previous_active_attachment() {
        let closed=Rc::new(Cell::new(0));
        let mut link=Link::new(Mode::Persistent);
        let open=||Ok(Fake(closed.clone()));
        let ok=|_: &mut Fake|Ok(());
        assert!(link.run(1,true,||true,Instant::now,open,ok).is_ok());
        assert!(link.run(2,true,||true,Instant::now,open,ok).is_ok());
        assert_eq!(closed.get(),1);
        assert!(matches!(link.run(2,true,||false,Instant::now,||panic!("standby dial"),ok),Err(PollError::Fenced)));
        assert_eq!(closed.get(),2);
    }
}
