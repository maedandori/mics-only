
#[cfg(all(test, unix))]
mod fb214_isolated_tests {
    use super::*;
    use rsfbclient::Execute;
    use std::{cell::Cell, collections::BTreeSet, net::{SocketAddr, TcpStream}, process::{Command, Stdio}, thread};
    const DB: &str = "/tmp/m36/fixture/opt36-test.fdb";
    fn guard() {
        assert_eq!(std::env::var("MICS_OPT36_DISPOSABLE").as_deref(), Ok(DB));
        assert_eq!(std::env::var("MICS_OPT214_DISPOSABLE").as_deref(), Ok("network-disabled-container"));
    }
    fn attach() -> Result<SimpleConnection, FbError> {
        let mut b = rsfbclient::builder_pure_rust();
        b.host("127.0.0.1").port(31366).db_name(DB).user("SYSDBA").pass("synthetic_test_only");
        b.connect().map(Into::into)
    }
    fn sample(db: &mut SimpleConnection) -> Result<(i64, i64, i64), ReadFailure> {
        transaction(db, |tx| {
            let [(value, attachment, transaction_id)] = query::<_,_,(i64,i64,i64)>(
                tx, "SELECT VALUE_N, CURRENT_CONNECTION, CURRENT_TRANSACTION FROM OPT36_PROBE WHERE ID=1", ()
            )?.try_into().map_err(|_| "expected one disposable probe row")?;
            Ok((value, attachment, transaction_id))
        })
    }
    fn write_value(db: &mut SimpleConnection, n: i64) {
        let mut tx = SimpleTransaction::new(db, TransactionConfiguration::default()).unwrap();
        tx.execute("UPDATE OPT36_PROBE SET VALUE_N=? WHERE ID=1", (n,)).unwrap();
        tx.commit().unwrap();
    }
    fn assert_idle(db: &mut SimpleConnection, id: i64) {
        let [(count,)] = transaction(db, |tx| query::<_,_,(i64,)>(
            tx, "SELECT COUNT(*) FROM MON$TRANSACTIONS WHERE MON$ATTACHMENT_ID=?", (id,)
        ).map_err(ReadProblem::from)).unwrap().try_into().unwrap();
        assert_eq!(count, 0, "reader left an idle transaction: attachment {id}");
    }
    #[test]
    #[ignore = "isolated Firebird 2.1.4 only"]
    fn real_360_reads() {
        guard();
        let mut writer = attach().unwrap();
        for (mode, label, expected) in [(Mode::Fresh, "fresh", 360), (Mode::Persistent, "persistent", 1)] {
            let mut link = Link::new(mode);
            let mut opens = 0;
            let mut attachments = BTreeSet::new();
            let mut transactions = BTreeSet::new();
            let mut micros = Vec::new();
            for value in 0..360i64 {
                write_value(&mut writer, value);
                let started = Instant::now();
                let (seen, attachment, tx) = link.run(1, || true, Instant::now, || {
                    opens += 1; attach()
                }, sample).unwrap();
                micros.push(started.elapsed().as_micros());
                assert_eq!(seen, value);
                attachments.insert(attachment);
                assert!(transactions.insert(tx), "reused transaction ID");
                assert_idle(&mut writer, attachment);
            }
            link.release();
            assert_eq!(opens, expected);
            assert_eq!(attachments.len(), expected);
            assert_eq!(transactions.len(), 360);
            micros.sort_unstable();
            let mean = micros.iter().sum::<u128>() as f64 / 360.0 / 1000.0;
            println!("real_360 mode={label} opens={opens} distinct_attachments={} transactions={} idle=0 mean_ms={mean:.3} p95_ms={:.3} p99_ms={:.3}",
                attachments.len(), transactions.len(), micros[341] as f64 / 1000.0, micros[356] as f64 / 1000.0);
        }
    }
    fn wait_for_port(up: bool) {
        let addr: SocketAddr = "127.0.0.1:31366".parse().unwrap();
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            let listening = TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_ok();
            if listening == up { break; }
            assert!(Instant::now() < end, "disposable server port did not change state");
            thread::sleep(Duration::from_millis(200));
        }
    }
    fn wait_retry(link: &Link<SimpleConnection>) {
        let remaining = link.retry_at.expect("expected retry deadline").saturating_duration_since(Instant::now());
        thread::sleep(remaining + Duration::from_millis(20));
    }
    #[test]
    #[ignore = "isolated Firebird 2.1.4 only; restarts only verified fixture process"]
    fn real_restart_and_reconnect() {
        guard();
        let pid: u32 = std::env::var("MICS_OPT214_SERVER_PID").unwrap().parse().unwrap();
        assert!(pid > 1);
        assert_eq!(std::fs::read_link(format!("/proc/{pid}/exe")).unwrap(), std::path::PathBuf::from("/opt/firebird/bin/fbserver"));
        let mut writer = attach().unwrap();
        write_value(&mut writer, 700);
        let mut link = Link::new(Mode::Persistent);
        let attempts = Cell::new(0);
        let open = || { attempts.set(attempts.get()+1); attach() };
        let (seen, old_attachment, _) = link.run(1, || true, Instant::now, open, sample).unwrap();
        assert_eq!(seen, 700);
        assert_idle(&mut writer, old_attachment);
        drop(writer);
        assert!(Command::new("kill").args(["-TERM", &pid.to_string()]).status().unwrap().success());
        wait_for_port(false);
        let offline = Instant::now();
        assert!(matches!(link.run(1, || true, Instant::now, open, sample), Err(PollError::Failed(_))));
        assert!(link.inner.is_none(), "dead attachment retained");
        assert_eq!(attempts.get(), 1);
        assert!(matches!(link.run(1, || true, Instant::now, open, sample), Err(PollError::Backoff)));
        wait_retry(&link);
        assert!(matches!(link.run(1, || true, Instant::now, open, sample), Err(PollError::Failed(_))));
        assert_eq!(attempts.get(), 2);
        let mut server = Command::new("/opt/firebird/bin/fbserver").arg("-a")
            .stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
        wait_for_port(true);
        let mut writer = attach().unwrap();
        write_value(&mut writer, 701);
        wait_retry(&link);
        let (seen, attachment, _) = link.run(1, || true, Instant::now, open, sample).unwrap();
        assert_eq!(seen, 701);
        assert_idle(&mut writer, attachment);
        assert_eq!(attempts.get(), 3);
        let recovery = offline.elapsed();
        link.release();
        drop(writer);
        server.kill().unwrap();
        let _ = server.wait();
        println!("real_restart recovered_fresh_value=701 attachment_attempts=3 idle=0 elapsed_ms={}", recovery.as_millis());
    }
}
