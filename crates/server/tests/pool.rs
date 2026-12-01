//! The fill pool through real worker processes (the server binary in job mode, under `prlimit`
//! as the server starts it): seeds byte for byte those of a job in a process of its own, and
//! what a worker that is killed, runs out of memory, overruns, is used up or refuses does to
//! its job and the pool. Feature `pool-tests`; CI's `check` job runs it on every PR.
#![allow(
    unused_crate_dependencies,
    reason = "an integration test sees every dependency of the server package"
)]

mod support {
    pub mod fills;
}

use config::Limits;
use data_fill::job;
use data_fill::prepared::Prepared;
use data_fill::synth::Shape;
use log::BlobKey;
use server::pool::{Job, Pool};
use server::{Failure, run_job};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use support::fills::{alone, head, prepared, small};

const BIN: &str = env!("CARGO_BIN_EXE_constellation-server");

/// The design limits with a pool of one worker.
const ON: Limits = Limits { fill_pool_workers: 1, ..Limits::DESIGN };

fn pool(bin: &Path, limits: Limits) -> Pool {
    Pool::new(bin.to_owned(), limits).expect("a pool of at least one worker")
}

fn job<'a>(head: &'a [u8], key: &'a BlobKey, file: &'a [u8]) -> Job<'a> {
    Job { head, key, file }
}

/// What a `fill` job in a process of its own answers: the path the pool stands in for.
async fn own_process(head: &[u8], file: &[u8]) -> Result<Vec<u8>, Failure> {
    let l = Limits::DESIGN;
    let input = job::frame(head, file).unwrap();
    run_job(Path::new(BIN), "fill", &input, &l, Duration::from_millis(l.fill_timeout_ms)).await
}

/// The server binary under a name of this test's own, so its workers can be told from every
/// other test's in `/proc`: a hard link, in a folder of the test's own under cargo's folder
/// for test files. Reads as its path; the folder is removed with it.
///
/// A link, never a copy. Writing a program and running it from a process that has other
/// threads starting processes at the same time can fail: a child forked while the copy is
/// still open for writing holds that open file until it execs, and meanwhile the kernel
/// refuses to run the program (text file busy; `prlimit` then exits with status 126). A
/// link opens nothing for writing, and costs no disk space either.
struct OwnBinary {
    dir: PathBuf,
    bin: PathBuf,
}

impl std::ops::Deref for OwnBinary {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.bin
    }
}

impl Drop for OwnBinary {
    fn drop(&mut self) {
        if let Err(e) = std::fs::remove_dir_all(&self.dir) {
            eprintln!("{}: not removed: {e}", self.dir.display());
        }
    }
}

impl OwnBinary {
    /// Put the server binary at the path (again).
    fn link(&self) {
        clear(&self.bin);
        std::fs::hard_link(BIN, &self.bin).expect("a hard link beside cargo's test files");
    }

    /// Put in its place a script that stops itself: a worker that takes a job and never
    /// answers it.
    fn stand_in(&self) {
        clear(&self.bin);
        assert!(write_stand_in(&self.bin), "the stand-in script is written");
    }
}

/// Remove the file at `path`. Nothing there is fine; any other failure stops the test: what
/// is there may be a link to the server binary, and nothing may be written while it is.
fn clear(path: &Path) {
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => panic!("{}: not removed: {e}", path.display()),
    }
}

/// Write the stand-in script as a new file at `path`; false when it could not be. Only ever
/// as a new file (the shell's no-clobber: it creates the file or fails): a path that still
/// exists may be a hard link to the server binary, and writing to it would write into the
/// binary. Written by a child process, so this one never holds a program open for writing.
fn write_stand_in(path: &Path) -> bool {
    let write = "set -C; printf '#!/bin/sh\\nkill -STOP $$\\n' > \"$1\" && chmod +x \"$1\"";
    let wrote = std::process::Command::new("/bin/sh")
        .args(["-c", write, "sh"])
        .arg(path)
        .stderr(std::process::Stdio::null())
        .status();
    wrote.unwrap().success()
}

fn own_binary(test: &str) -> OwnBinary {
    let tmp = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let dir = tmp.join(format!("pool-it-{test}-{}", std::process::id()));
    drop(std::fs::remove_dir_all(&dir));
    std::fs::create_dir_all(&dir).unwrap();
    // As `/proc` names it: its executable link is compared with this path.
    let dir = std::fs::canonicalize(dir).unwrap();
    let own = OwnBinary { bin: dir.join("server-copy"), dir };
    own.link();
    own
}

/// Whether process `pid` is a worker of `bin`, at any point of its start: `prlimit` about to
/// run it (then `bin` is in its command line) or `bin` itself (then it is its executable).
/// The command line alone does not say: while a process execs it reads as empty. It is read
/// first, the executable second: the kernel names the new executable before it swaps the
/// command line out, so a process that is past the first is already at the second.
fn ours(pid: u32, bin: &Path) -> bool {
    let named = std::fs::read(format!("/proc/{pid}/cmdline"))
        .is_ok_and(|c| String::from_utf8_lossy(&c).contains(&*bin.to_string_lossy()));
    named || std::fs::read_link(format!("/proc/{pid}/exe")).is_ok_and(|exe| exe == bin)
}

/// The processes that are workers of `bin` ([`ours`]).
fn running(bin: &Path) -> Vec<u32> {
    std::fs::read_dir("/proc")
        .unwrap()
        .filter_map(Result::ok)
        .filter_map(|e| e.file_name().to_str()?.parse::<u32>().ok())
        .filter(|pid| ours(*pid, bin))
        .collect()
}

/// Whether process `pid` is stopped (state `T` in its `/proc` stat).
fn stopped(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat"))
        .is_ok_and(|stat| stat.rsplit_once(") ").is_some_and(|(_, rest)| rest.starts_with('T')))
}

fn signal(pid: u32, which: &str) {
    let sent = std::process::Command::new("kill").args([which, &pid.to_string()]).status();
    assert!(sent.unwrap().success(), "kill {which} {pid}");
}

fn kill(pid: u32) {
    signal(pid, "-KILL");
}

/// Stop process `pid` where it is, and wait until it is stopped: whatever it is given after
/// this it cannot finish, so a job on it is in flight for as long as the test needs.
async fn freeze(pid: u32) {
    signal(pid, "-STOP");
    until("the worker is stopped", || stopped(pid)).await;
}

/// Give other tasks the thread until `found` gives something: a signal the test waits on,
/// never a sleep. What it gives is what the test goes on with, from that one look.
async fn until_some<T>(what: &str, mut found: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if let Some(it) = found() {
            return it;
        }
        assert!(Instant::now() < deadline, "never: {what}");
        tokio::task::yield_now().await;
    }
}

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    until_some(what, || done().then_some(())).await;
}

/// Byte identity through real processes: on two worlds, for one and ten players and six
/// seeds, the pooled seed is the seed of a `fill` job in its own process,
/// which is the seed the job's code gives in this process. The worker's cache holds one of
/// the two worlds, so every other job drops a world and loads it again, and a worker is
/// replaced every five jobs, so the jobs of one request run on both sides of a recycle.
#[tokio::test]
async fn a_pooled_seed_is_byte_for_byte_the_seed_of_a_job_in_its_own_process() {
    let worlds = [prepared(&small(), 1), prepared(&Shape { checks: 200, ..Shape::heavy() }, 2)];
    let held = |w: &(BlobKey, Vec<u8>, _)| Prepared::open(&w.1).unwrap().held_bytes();
    let one_world = held(&worlds[0]).max(held(&worlds[1]));
    let limits = Limits { fill_worker_cache_bytes: one_world, fill_worker_jobs: 5, ..ON };
    let pool = pool(Path::new(BIN), limits);
    let ten: Vec<String> = (0..10).map(|p| format!("P{p}")).collect();
    let ten: Vec<&str> = ten.iter().map(String::as_str).collect();
    let (mut pids, mut filled) = (Vec::new(), 0);
    for rng in 1..=6 {
        for names in [&["Ann"][..], &ten] {
            for (key, file, instance) in &worlds {
                let head = head(names, instance, rng);
                let own = own_process(&head, file).await;
                assert_eq!(pool.fill(job(&head, key, file)).await, own);
                if let Ok(seed) = own {
                    assert_eq!(alone(&head, file).unwrap(), seed);
                    filled += 1;
                }
                pids.extend(pool.idle_pids());
            }
        }
    }
    assert!(filled >= 20, "only {filled} of 24 jobs filled: too few to show identity");
    pids.dedup();
    assert!(pids.len() >= 4, "24 jobs at five a worker: {pids:?}");
}

/// A refusal reads the same with and without the pool: a request that is no request, and a
/// world that does not load (which the server answers by preparing it again).
#[tokio::test]
async fn a_refusal_is_worded_as_a_job_in_its_own_process_words_it() {
    let pool = pool(Path::new(BIN), ON);
    let (key, file, instance) = prepared(&small(), 1);
    let good = head(&["Ann"], &instance, 1);
    let junk = b"not a prepared world".to_vec();
    let junk_key = log::blob_key(&junk);
    for (head, key, file) in [(&b"{"[..], &key, &file), (&good[..], &junk_key, &junk)] {
        let pooled = pool.fill(job(head, key, file)).await;
        let Err(Failure::Refused(why)) = &pooled else { panic!("{pooled:?}") };
        assert!(why.ends_with("(exit status: 1)"), "{why}");
        assert_eq!(pooled, own_process(head, file).await);
    }
    let unloadable = pool.fill(job(&good, &junk_key, &junk)).await.unwrap_err();
    assert!(unloadable.to_string().starts_with(job::UNLOADABLE), "{unloadable}");
}

/// A job never fails for what its worker went through before it: a worker that has taken a
/// job and is killed in the middle of the next one costs that job nothing but time. It runs
/// again on a new worker and gives the right bytes, as does the job waiting behind it. In the
/// middle by construction: the worker is stopped before the job is asked, so it holds the job
/// and cannot answer it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_job_whose_reused_worker_is_killed_runs_again_on_a_new_one() {
    let bin = own_binary("killed-reused");
    let pool = Arc::new(pool(&bin, ON));
    let (key, file, instance) = prepared(&small(), 1);
    let quick = head(&["Ann"], &instance, 1);
    assert!(pool.fill(job(&quick, &key, &file)).await.is_ok());
    let first = pool.idle_pids();
    assert_eq!(first.len(), 1);
    freeze(first[0]).await;

    let other = head(&["Bo"], &instance, 2);
    let want = alone(&other, &file).unwrap();
    let caught = {
        let (pool, file) = (Arc::clone(&pool), file.clone());
        tokio::spawn(async move { pool.fill(job(&other, &key, &file)).await })
    };
    until("the job takes the worker", || pool.idle_pids().is_empty()).await;
    // Behind it in line, for the one worker.
    let waiting = {
        let (pool, quick, file) = (Arc::clone(&pool), quick.clone(), file.clone());
        tokio::spawn(async move { pool.fill(job(&quick, &key, &file)).await })
    };
    assert!(!caught.is_finished(), "a stopped worker answers nothing");
    kill(first[0]);
    assert_eq!(caught.await.unwrap(), Ok(want));
    assert_eq!(waiting.await.unwrap(), Ok(alone(&quick, &file).unwrap()));
    let second = pool.idle_pids();
    assert!(second.len() == 1 && second != first, "a new worker: {first:?} then {second:?}");
    assert_eq!(running(&bin), second, "and the killed one is gone");
}

/// A job that fails on a worker that is new for it fails for real, alone, and says so: a
/// worker killed in the middle of its first job. The next job gets a new worker. In the
/// middle by construction: the pool's program is, for that one job, a script that stops
/// itself, so the worker the pool started for the job never answers it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_job_whose_new_worker_is_killed_fails_alone_and_the_pool_recovers() {
    let bin = own_binary("killed-new");
    bin.stand_in();
    let pool = Arc::new(pool(&bin, ON));
    let (key, file, instance) = prepared(&small(), 1);
    let quick = head(&["Ann"], &instance, 1);
    let doomed = {
        let (pool, quick, file) = (Arc::clone(&pool), quick.clone(), file.clone());
        tokio::spawn(async move { pool.fill(job(&quick, &key, &file)).await })
    };
    // The worker, from the one look that shows it started and stopped.
    let worker = until_some("the worker starts and stops itself", || {
        running(&bin).into_iter().find(|pid| stopped(*pid))
    })
    .await;
    assert!(!doomed.is_finished(), "a stopped worker answers nothing");
    kill(worker);
    let failed = doomed.await.unwrap().unwrap_err();
    let Failure::Broken(why) = &failed else { panic!("{failed:?}") };
    assert!(why.contains("the fill worker stopped") && why.contains("signal: 9"), "{why}");
    assert!(running(&bin).is_empty(), "nothing ran it a second time");

    bin.link();
    assert_eq!(pool.fill(job(&quick, &key, &file)).await, Ok(alone(&quick, &file).unwrap()));
}

/// A worker killed between two jobs fails neither, whether the pool has seen it stop or not:
/// the next job is asked at once, with no wait for the dead worker to be noticed.
#[tokio::test]
async fn a_worker_killed_between_jobs_fails_no_job() {
    let bin = own_binary("killed-idle");
    let pool = pool(&bin, ON);
    let (key, file, instance) = prepared(&small(), 1);
    let head = head(&["Ann"], &instance, 1);
    let want = alone(&head, &file).unwrap();
    for _ in 0..5 {
        assert_eq!(pool.fill(job(&head, &key, &file)).await.as_ref(), Ok(&want));
        let idle = pool.idle_pids();
        kill(idle[0]);
        assert_eq!(pool.fill(job(&head, &key, &file)).await.as_ref(), Ok(&want));
        assert!(pool.idle_pids() != idle);
    }
}

/// What earlier jobs leave in a worker never fails a later one: under an address-space cap a
/// few megabytes over what one job needs, with nothing replacing the worker early, a worker
/// that keeps world after world runs out of memory in the middle of some job. Every job is
/// filled all the same, because that one ran again on a new worker; alone it would never
/// have failed.
#[tokio::test]
async fn a_job_whose_worker_ran_out_of_memory_after_others_is_filled_on_a_new_one() {
    let bin = own_binary("memory");
    // One thread: the probe's peak is then what its job holds, not malloc arenas reserved for
    // other threads, which later jobs would fill without growing the address space.
    let never_early = Limits {
        fill_worker_recycle_percent: 100,
        fill_worker_jobs: usize::MAX,
        fill_threads: 1,
        ..ON
    };
    // Another game name is another prepared file: a world the worker has not kept.
    let world = |n: usize| {
        let (mut manifest, instance) = data_fill::synth::world(&Shape::default(), 1, 0);
        manifest["game"] = format!("Synth {n}").into();
        manifest["version"] = "1".into();
        let out = job::prepare(manifest.to_string().as_bytes()).unwrap();
        let file = job::unframe(&out).unwrap().1.to_vec();
        (log::blob_key(&file), file, instance)
    };
    // What one such job needs of address space, at its peak, in a worker of its own.
    let probe = pool(&bin, never_early);
    let (key, file, instance) = world(0);
    let head = head(&["Ann"], &instance, 1);
    let want = probe.fill(job(&head, &key, &file)).await.unwrap();
    let status = std::fs::read_to_string(format!("/proc/{}/status", probe.idle_pids()[0])).unwrap();
    let peak_kb = status.lines().find_map(|l| l.strip_prefix("VmPeak:")).unwrap();
    let peak = peak_kb.trim().trim_end_matches("kB").trim().parse::<u64>().unwrap() * 1024;
    drop(probe);

    let tight = Limits { fill_memory_bytes: peak + (3 << 20), ..never_early };
    let pool = pool(&bin, tight);
    assert_eq!(pool.fill(job(&head, &key, &file)).await.as_ref(), Ok(&want), "alone it fits");
    let first = pool.idle_pids();
    let mut replaced = false;
    for n in 1..200 {
        let (key, file, _) = world(n);
        let filled = pool.fill(job(&head, &key, &file)).await;
        assert!(filled.is_ok(), "job {n} failed for what jobs before it left: {filled:?}");
        if pool.idle_pids() != first {
            replaced = true;
            break;
        }
    }
    assert!(replaced, "the worker never ran out: the test shows nothing");
}

/// A job that does not fit the address-space cap even in a worker of its own fails, as a job
/// child's would, and leaves no process.
#[tokio::test]
async fn a_job_over_the_address_space_cap_fails_and_leaves_no_process() {
    let bin = own_binary("too-small");
    let pool = pool(&bin, Limits { fill_memory_bytes: 4 << 20, ..ON });
    let (key, file, instance) = prepared(&small(), 1);
    let head = head(&["Ann"], &instance, 1);
    let failed = pool.fill(job(&head, &key, &file)).await.unwrap_err();
    let Failure::Broken(why) = &failed else { panic!("{failed:?}") };
    assert!(why.contains("the fill worker stopped"), "{why}");
    assert!(pool.idle_pids().is_empty() && running(&bin).is_empty(), "{:?}", running(&bin));
}

/// A job past its time is killed with its worker, reported as a one-job child's overrun is,
/// and leaves no process behind.
#[tokio::test]
async fn a_job_past_its_time_ends_its_worker_and_leaves_no_process() {
    let bin = own_binary("overrun");
    // Too short for any process to start and answer.
    let pool = pool(&bin, Limits { fill_timeout_ms: 1, ..ON });
    let (key, file, instance) = prepared(&small(), 1);
    let head = head(&["Ann"], &instance, 1);
    let failed = pool.fill(job(&head, &key, &file)).await.unwrap_err();
    assert_eq!(failed, Failure::Broken("timed out after 0 s and was killed".into()));
    assert!(pool.idle_pids().is_empty() && running(&bin).is_empty(), "{:?}", running(&bin));
}

/// A worker is replaced by a fresh process after `fill_worker_jobs` jobs and after any job it
/// refuses, and no worker is left over.
#[tokio::test]
async fn a_worker_is_replaced_after_its_jobs_and_after_a_refusal() {
    let bin = own_binary("recycled");
    let pool = pool(&bin, Limits { fill_worker_jobs: 2, ..ON });
    let (key, file, instance) = prepared(&small(), 1);
    let head = head(&["Ann"], &instance, 1);
    let want = alone(&head, &file).unwrap();
    let fill = || pool.fill(job(&head, &key, &file));

    assert_eq!(fill().await.as_ref(), Ok(&want));
    let first = pool.idle_pids();
    assert_eq!(first.len(), 1);
    assert_eq!(fill().await.as_ref(), Ok(&want));
    assert!(pool.idle_pids().is_empty(), "two jobs: it is not kept for a third");
    assert_eq!(fill().await.as_ref(), Ok(&want));
    let second = pool.idle_pids();
    assert!(second.len() == 1 && second != first);

    // A refusal is the job's own answer, and ends the worker that gave it.
    assert!(matches!(pool.fill(job(b"{", &key, &file)).await, Err(Failure::Refused(_))));
    assert!(pool.idle_pids().is_empty() && running(&bin).is_empty(), "{:?}", running(&bin));
    assert_eq!(fill().await.as_ref(), Ok(&want));
}

/// A worker is replaced when its address space after a job is over the configured share of
/// the cap, and when its hard CPU cap could not grant one more whole job: at once where its
/// life holds one job, never while it holds many.
#[tokio::test]
async fn a_worker_is_replaced_when_its_size_or_its_cpu_time_leave_the_next_job_too_little() {
    let (key, file, instance) = prepared(&small(), 1);
    let head = head(&["Ann"], &instance, 1);
    let want = alone(&head, &file).unwrap();
    // One percent of the cap is less than any process's address space; a life of two
    // one-second jobs has no room for a second job once a second is kept in hand, whatever
    // the first used (none, as read in clock ticks, on a fast machine).
    let at_once = [
        ("size", Limits { fill_worker_recycle_percent: 1, ..ON }),
        ("cpu", Limits { fill_cpu_secs: 1, fill_worker_jobs: 2, ..ON }),
    ];
    for (which, limits) in at_once {
        let bin = own_binary(&format!("fit-{which}"));
        let pool = pool(&bin, limits);
        assert_eq!(pool.fill(job(&head, &key, &file)).await.as_ref(), Ok(&want));
        assert!(pool.idle_pids().is_empty() && running(&bin).is_empty(), "{which}");
    }
}

/// Every job on a worker gets what a one-job child gets: before a later job the worker's soft
/// CPU cap is what it has used, rounded down, plus `fill_cpu_secs`, under a hard cap for its
/// life; and the worker runs with the malloc arena cap and nothing else in its environment.
/// Fails if earlier jobs' CPU time counts against a later job, or the arena cap is not set.
#[tokio::test]
async fn a_later_job_on_a_worker_gets_a_whole_jobs_cpu_time() {
    let (key, file, instance) = prepared(&small(), 1);
    let one = head(&["Ann"], &instance, 1);
    let want = alone(&one, &file).unwrap();
    // A first job that uses over a CPU second (a debug build), so a grant shows above the cap
    // the worker started with.
    let (big_key, big_file, big) = prepared(&Shape::heavy(), 1);
    let names: Vec<String> = (0..40).map(|k| format!("P{k}")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let big_head = head(&names, &big, 1);
    let bin = own_binary("grant");
    let limits = Limits { fill_cpu_secs: 30, fill_worker_jobs: 10, ..ON };
    let pool = pool(&bin, limits);
    // (soft, hard) CPU seconds of `pid`, from `/proc/<pid>/limits`.
    let cpu = |pid: u32| {
        let limits = std::fs::read_to_string(format!("/proc/{pid}/limits")).unwrap();
        let line = limits.lines().find(|l| l.starts_with("Max cpu time")).unwrap().to_owned();
        let v: Vec<u64> = line.split_whitespace().filter_map(|x| x.parse().ok()).collect();
        (v[0], v[1])
    };
    // CPU seconds `pid` has used, over all its threads (clock ticks of 10 ms).
    let used = |pid: u32| {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
        let after: Vec<u64> = stat
            .rsplit_once(')')
            .unwrap()
            .1
            .split_whitespace()
            .skip(11)
            .take(2)
            .map(|x| x.parse().unwrap())
            .collect();
        (after[0] + after[1]) / 100
    };
    assert!(pool.fill(job(&big_head, &big_key, &big_file)).await.is_ok());
    let pid = pool.idle_pids()[0];
    assert_eq!(cpu(pid), (30, 300), "a fresh worker: one job's soft cap, its life's hard cap");
    let env = std::fs::read(format!("/proc/{pid}/environ")).unwrap();
    assert_eq!(env, format!("MALLOC_ARENA_MAX={}\0", config::FILL_MALLOC_ARENAS).into_bytes());
    let before = used(pid);
    assert!(before >= 1, "the first job used under a CPU second: the test shows nothing");
    for _ in 0..3 {
        let had = used(pid);
        assert_eq!(pool.fill(job(&one, &key, &file)).await.as_ref(), Ok(&want));
        assert_eq!(pool.idle_pids(), [pid], "kept");
        // Granted before the job: what it had used then, rounded down, plus a job.
        assert_eq!(cpu(pid), (had + 30, 300));
    }
}

/// A job that overruns its CPU time on a reused worker fails as a one-job child's would, and
/// is not run again on a fresh worker (which would give it a second whole job's time). Fails
/// when a worker stopped at its CPU cap is taken for a broken worker.
#[tokio::test]
async fn a_job_past_its_cpu_time_on_a_reused_worker_is_not_run_again() {
    let (key, file, instance) = prepared(&small(), 1);
    let small_head = head(&["Ann"], &instance, 1);
    let want = alone(&small_head, &file).unwrap();
    // A room far over one CPU second in a debug build.
    let (big_key, big_file, big) = prepared(&Shape::heavy(), 1);
    let names: Vec<String> = (0..300).map(|k| format!("P{k}")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let big_head = head(&names, &big, 1);
    let bin = own_binary("cpu-overrun");
    let pool = pool(&bin, Limits { fill_cpu_secs: 1, fill_worker_jobs: 10, ..ON });
    assert_eq!(pool.fill(job(&small_head, &key, &file)).await.as_ref(), Ok(&want));
    assert_eq!(pool.idle_pids().len(), 1, "reused for the next job");
    let failed = pool.fill(job(&big_head, &big_key, &big_file)).await.unwrap_err();
    assert_eq!(failed, Failure::Broken("used more than its 1 CPU seconds and was stopped".into()));
    assert!(pool.idle_pids().is_empty() && running(&bin).is_empty(), "{:?}", running(&bin));
}

/// Backpressure: jobs asked at once take a worker each up to the pool's size and wait in
/// line past it, and every one is filled.
#[tokio::test]
async fn jobs_past_the_pools_size_wait_for_a_free_worker() {
    let (key, file, instance) = prepared(&small(), 1);
    let head = head(&["Ann"], &instance, 1);
    let want = alone(&head, &file).unwrap();
    for workers in [1, 2] {
        let bin = own_binary(&format!("line-{workers}"));
        let pool = pool(&bin, Limits { fill_pool_workers: workers, ..ON });
        let fill = || pool.fill(job(&head, &key, &file));
        let (a, b, c) = tokio::join!(fill(), fill(), fill());
        assert_eq!(
            (a.unwrap(), b.unwrap(), c.unwrap()),
            (want.clone(), want.clone(), want.clone())
        );
        assert_eq!(pool.idle_pids().len(), workers, "three jobs at once on {workers}");
        assert_eq!(running(&bin).len(), workers);
    }
}

/// A request that goes away in the middle of its fill (its future is dropped) takes its
/// worker with it: no process is left, and no worker with half an answer in its pipe waits
/// for the next job. A pool that is dropped takes its idle workers with it. In the middle by
/// construction: the worker is stopped before the job is asked.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dropped_job_and_a_dropped_pool_leave_no_process() {
    let bin = own_binary("dropped");
    let pool = Arc::new(pool(&bin, ON));
    let (key, file, instance) = prepared(&small(), 1);
    let quick = head(&["Ann"], &instance, 1);
    let want = alone(&quick, &file).unwrap();
    assert_eq!(pool.fill(job(&quick, &key, &file)).await.as_ref(), Ok(&want));
    let worker = pool.idle_pids()[0];
    freeze(worker).await;
    let gone = {
        let (pool, quick, file) = (Arc::clone(&pool), quick.clone(), file.clone());
        tokio::spawn(async move { pool.fill(job(&quick, &key, &file)).await })
    };
    until("the job takes the worker", || pool.idle_pids().is_empty()).await;
    gone.abort();
    assert!(gone.await.unwrap_err().is_cancelled());
    until("the dropped job's worker is gone", || !ours(worker, &bin)).await;
    assert!(pool.idle_pids().is_empty() && running(&bin).is_empty());

    assert_eq!(pool.fill(job(&quick, &key, &file)).await, Ok(want));
    let idle = pool.idle_pids();
    assert_eq!(running(&bin), idle, "an idle worker");
    drop(pool);
    until("the dropped pool's worker is gone", || !ours(idle[0], &bin)).await;
    assert!(running(&bin).is_empty());
}

/// The stand-in script is never written into a file that is already there: a test's binary
/// is a hard link to the server binary, so a write through a link left in place would
/// overwrite the server binary itself. Shown on a decoy: a file and a hard link to it, as the
/// server binary and a test's link are. The write through the link is refused and the file
/// is untouched; a link that cannot be removed stops a test before anything is written.
#[test]
fn the_stand_in_is_never_written_through_a_link_left_in_place() {
    let own = own_binary("no-clobber");
    let (decoy, link) = (own.dir.join("decoy"), own.dir.join("link"));
    std::fs::write(&decoy, "the server binary").unwrap();
    std::fs::hard_link(&decoy, &link).unwrap();
    assert!(!write_stand_in(&link), "an existing path is refused");
    assert_eq!(std::fs::read_to_string(&decoy).unwrap(), "the server binary");
    // Once the link is gone the script is written, as a file of its own.
    clear(&link);
    assert!(write_stand_in(&link));
    assert!(std::fs::read_to_string(&link).unwrap().starts_with("#!/bin/sh"));
    assert_eq!(std::fs::read_to_string(&decoy).unwrap(), "the server binary");
    // Nothing to remove is fine; a path that cannot be removed (a folder) stops the test.
    clear(&own.dir.join("never there"));
    let folder = own.dir.clone();
    assert!(std::panic::catch_unwind(move || clear(&folder)).is_err());
}

/// The look into `/proc` these tests rest on never loses a worker that is starting: from the
/// first sighting (`prlimit`, the copy in its arguments) to the worker running the copy, it
/// is seen at every look. Fails with a look at the command line alone, which reads as empty
/// while a process execs: a test that found a worker and looked again for its id found none.
#[test]
fn a_starting_worker_is_in_sight_at_every_look() {
    let bin = own_binary("in-sight");
    let is_exe =
        |pid: u32| std::fs::read_link(format!("/proc/{pid}/exe")).is_ok_and(|exe| exe == *bin);
    for start in 0..100 {
        let mut worker = std::process::Command::new("/usr/bin/prlimit")
            .args(["--as=1073741824", "--"])
            .arg(&*bin)
            .args(["fill-job", "worker=1048576,1048576", "1"])
            .env_clear()
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let pid = worker.id();
        let mut seen = false;
        let deadline = Instant::now() + Duration::from_secs(60);
        // Until it runs the copy and is seen doing so; the worker waits on its stdin. A
        // worker that ended instead (`prlimit` refused to start it) or never gets there
        // fails the test here, it does not spin.
        while !(seen && is_exe(pid)) {
            let ended = worker.try_wait().unwrap();
            assert!(ended.is_none(), "start {start}: worker {pid} ended early: {ended:?}");
            assert!(Instant::now() < deadline, "start {start}: worker {pid} never ran the copy");
            let now = ours(pid, &bin);
            assert!(now || !seen, "start {start}: worker {pid} was seen and then was not");
            seen |= now;
        }
        assert!(ours(pid, &bin), "start {start}: worker {pid} runs the copy and is not seen");
        drop(worker.stdin.take());
        assert!(worker.wait().unwrap().success());
    }
}

/// A worker whose server is gone (killed, so nothing told the worker) ends by itself: its
/// stdin closes, and it exits cleanly without a job. A pooled worker's command line, as
/// `ps` shows one: this binary in job mode, its limits in the job's name.
#[test]
fn a_worker_whose_server_is_gone_exits_by_itself() {
    let mut worker = std::process::Command::new(BIN)
        .args(["fill-job", "worker=1048576,1048576", "1"])
        .env_clear()
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    drop(worker.stdin.take());
    assert!(worker.wait().unwrap().success());
    // And a job name that only looks like a worker's is refused, not served.
    let bad = std::process::Command::new(BIN).args(["fill-job", "worker=1", "1"]).output().unwrap();
    assert!(!bad.status.success());
    assert!(String::from_utf8_lossy(&bad.stderr).contains("bad worker caps"));
    // So is a thread count out of range.
    for threads in ["0", "65", "x", ""] {
        let bad = std::process::Command::new(BIN)
            .args(["fill-job", "worker=1048576,1048576", threads])
            .output()
            .unwrap();
        assert!(!bad.status.success(), "{threads:?}");
        assert!(String::from_utf8_lossy(&bad.stderr).contains("threads"), "{threads:?}");
    }
}
