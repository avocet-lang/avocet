#![allow(unsafe_code)]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use avocet_rt::{
    AuditScope, CancelToken, Coroutine, Poll, TaskContext, TaskError, avocet_str_drop,
    avocet_str_new, avocet_task_is_cancelled, avocet_task_scope_cancel, avocet_task_scope_enter,
    avocet_task_scope_exit, avocet_task_sleep_ms, block_on, task_scope, task_scope_with_token,
    task_timeout,
};

#[test]
fn native_pool_resumes_frames_and_cancels_parked_tasks() {
    use avocet_rt::{avocet_task_await, avocet_task_join, avocet_task_spawn};

    unsafe extern "C" fn poll(frame: *mut u8) -> i64 {
        let (polls, delay) = unsafe { &*frame.cast::<(AtomicUsize, i64)>() };
        if polls.fetch_add(1, Ordering::Release) == 0 {
            *delay
        } else {
            0
        }
    }

    let scope = avocet_task_scope_enter();
    let parked = std::array::from_fn::<_, 8, _>(|_| (AtomicUsize::new(0), 5_000i64));
    let handles: Vec<_> = parked
        .iter()
        .map(|frame| unsafe {
            avocet_task_spawn(scope, poll, std::ptr::from_ref(frame).cast_mut().cast())
        })
        .collect();
    let deadline = Instant::now() + Duration::from_secs(2);
    while parked
        .iter()
        .any(|(polls, _)| polls.load(Ordering::Acquire) == 0)
    {
        if Instant::now() >= deadline {
            unsafe {
                avocet_task_scope_exit(scope);
                for handle in handles {
                    avocet_task_join(handle);
                }
            }
            panic!("worker pool did not park every task before the deadline");
        }
        std::thread::yield_now();
    }
    let fast = (AtomicUsize::new(0), 2i64);
    unsafe {
        let handle = avocet_task_spawn(scope, poll, std::ptr::from_ref(&fast).cast_mut().cast());
        assert_eq!(avocet_task_await(handle), 1);
        assert_eq!(avocet_task_await(handle), 1);
        assert_eq!(avocet_task_join(handle), 1);
        avocet_task_scope_exit(scope);
        for handle in handles {
            assert_eq!(avocet_task_join(handle), 0);
        }
    }
    assert_eq!(fast.0.load(Ordering::Acquire), 2);
    assert!(
        parked
            .iter()
            .all(|(polls, _)| polls.load(Ordering::Acquire) == 1)
    );
}

/// Bound that only a hang exceeds. Prompt wake-up is measured by the speed tests.
const HANG: Duration = Duration::from_secs(30);

/// Two tasks that each run `work`, and a parent `defer`. Returns the elapsed time.
fn fetch_pair(work: impl Fn(&TaskContext) + Send + Sync + 'static) -> Duration {
    let log: Arc<Mutex<Vec<&'static str>>> = Arc::new(Mutex::new(Vec::new()));
    let log_defer = Arc::clone(&log);
    let work_1 = Arc::new(work);
    let work_2 = Arc::clone(&work_1);

    let start = Instant::now();
    let result: Result<(String, String), &'static str> = task_scope(|s, scope_ctx| {
        // Parent resource cleanup: `defer conn.release()`
        scope_ctx.defer(move || {
            log_defer.lock().unwrap().push("conn.release");
        });

        let t1 = s.spawn_fallible(move |ctx| -> Result<String, &'static str> {
            work_1(ctx);
            Ok("body:u1".to_string())
        });
        let t2 = s.spawn_fallible(move |ctx| -> Result<String, &'static str> {
            work_2(ctx);
            Ok("body:u2".to_string())
        });

        let r1 = t1.await_value().unwrap()?;
        let r2 = t2.await_value().unwrap()?;
        Ok((r1, r2))
    });
    let elapsed = start.elapsed();

    assert_eq!(result, Ok(("body:u1".to_string(), "body:u2".to_string())));
    assert_eq!(*log.lock().unwrap(), vec!["conn.release"]);
    elapsed
}

#[test]
fn fetch_pair_runs_concurrently_and_executes_parent_defer() {
    // Each task waits for the other to start, which only concurrent tasks can do.
    let started = AtomicUsize::new(0);
    fetch_pair(move |_| {
        started.fetch_add(1, Ordering::AcqRel);
        let deadline = Instant::now() + HANG;
        while started.load(Ordering::Acquire) < 2 {
            assert!(Instant::now() < deadline, "the tasks did not overlap");
            std::thread::yield_now();
        }
    });
}

#[test]
#[ignore = "speed test: run tools/run-local-tests.py --speed"]
fn fetch_pair_of_35ms_tasks_finishes_before_serial_time() {
    let elapsed_ms = fetch_pair(|ctx| {
        assert!(ctx.sleep_ms(35), "the task should not be cancelled");
    })
    .as_millis();
    println!("two concurrent 35 ms tasks: {elapsed_ms} ms");
    // macOS runners oversleep (about 140ms for this pair), so the bound there is loose.
    let limit_ms = if cfg!(target_os = "macos") { 250 } else { 68 };
    assert!(
        elapsed_ms < limit_ms,
        "expected concurrent fetch_pair (< {limit_ms}ms), took {elapsed_ms}ms"
    );
}

/// A failing task cancels a sibling that sleeps far longer than [`HANG`]. Returns the elapsed
/// time.
fn cancel_sleeping_sibling() -> Duration {
    let trace: Arc<Mutex<Vec<&'static str>>> = Arc::new(Mutex::new(Vec::new()));
    let t_parent = Arc::clone(&trace);
    let t_peer_1 = Arc::clone(&trace);
    let t_peer_2 = Arc::clone(&trace);
    let t_peer_3 = Arc::clone(&trace);

    let start = Instant::now();
    let result: Result<(String, String), &'static str> = task_scope(|s, scope_ctx| {
        scope_ctx.defer(move || {
            t_parent.lock().unwrap().push("parent:conn.release");
        });

        // Task 1 fails fast after 15ms, cancelling the entire scope!
        let t1 = s.spawn_fallible(|ctx| -> Result<String, &'static str> {
            let _ = ctx.sleep_ms(15);
            Err("http_500")
        });

        // Task 2 would sleep for a minute, registers 3 LIFO defers, and must wake on cancel!
        let t2 = s.spawn_fallible(move |ctx| -> Result<String, &'static str> {
            ctx.defer(move || t_peer_1.lock().unwrap().push("t2:defer_1"));
            ctx.defer(move || t_peer_2.lock().unwrap().push("t2:defer_2"));
            ctx.defer(move || t_peer_3.lock().unwrap().push("t2:defer_3"));

            let completed = ctx.sleep_ms(60_000);
            if !completed || ctx.is_cancelled() {
                return Err("cancelled");
            }
            Ok("never".to_string())
        });

        let r1 = t1.await_value().unwrap()?;
        let r2 = t2.await_value().unwrap()?;
        Ok((r1, r2))
    });
    let elapsed = start.elapsed();

    assert_eq!(result, Err("http_500"));
    assert!(
        elapsed < HANG,
        "cancellation did not wake the sibling: {elapsed:?}"
    );

    // Every child defer ran in strict LIFO order BEFORE task_scope returned!
    let events = trace.lock().unwrap().clone();
    let idx_d3 = events.iter().position(|&e| e == "t2:defer_3").unwrap();
    let idx_d2 = events.iter().position(|&e| e == "t2:defer_2").unwrap();
    let idx_d1 = events.iter().position(|&e| e == "t2:defer_1").unwrap();
    assert!(
        idx_d3 < idx_d2 && idx_d2 < idx_d1,
        "expected strict LIFO order [defer_3, defer_2, defer_1], got {events:?}"
    );
    assert!(
        events.contains(&"parent:conn.release"),
        "expected parent defer to run on error exit, got {events:?}"
    );
    elapsed
}

#[test]
fn fetch_pair_sibling_error_cancels_peer_and_runs_lifo_defers() {
    cancel_sleeping_sibling();
}

#[test]
#[ignore = "speed test: run tools/run-local-tests.py --speed"]
fn cancelled_sibling_wakes_under_250ms() {
    let elapsed_ms = cancel_sleeping_sibling().as_millis();
    println!("sibling cancelled after 15 ms: {elapsed_ms} ms");
    assert!(
        elapsed_ms < 250,
        "cancelled sibling should wake promptly (< 250ms), took {elapsed_ms}ms"
    );
}

/// A 30 ms timeout aborts a task that sleeps far longer than [`HANG`]. Returns the elapsed time.
fn time_out_sleeping_task() -> Duration {
    let trace: Arc<Mutex<Vec<i32>>> = Arc::new(Mutex::new(Vec::new()));
    let t1 = Arc::clone(&trace);
    let t2 = Arc::clone(&trace);
    let t3 = Arc::clone(&trace);

    let start = Instant::now();
    let res = task_timeout(Duration::from_millis(30), move |ctx| {
        // Allocate a Perceus heap string inside the task and release it in a `defer`!
        let scope = AuditScope::enter();
        let raw_str = unsafe { avocet_str_new(b"timed-resource".as_ptr(), 14) } as usize;

        ctx.defer(move || {
            unsafe {
                assert!(avocet_str_drop(raw_str as *mut u8));
            }
            let audit = scope.finish();
            assert!(
                audit.is_clean(),
                "timed-out task must leak 0 Perceus bytes: {audit:?}"
            );
            t1.lock().unwrap().push(1);
        });
        ctx.defer(move || t2.lock().unwrap().push(2));
        ctx.defer(move || t3.lock().unwrap().push(3));

        // Simulate slow I/O that must abort on timeout cancellation!
        let _ = ctx.sleep_ms(60_000);
        42
    });
    let elapsed = start.elapsed();

    assert_eq!(res, Err(TaskError::TimedOut { limit_ms: 30 }));
    assert!(
        elapsed < HANG,
        "the timeout did not abort the task: {elapsed:?}"
    );
    // Strict LIFO defer order guaranteed BEFORE `task_timeout` returned!
    assert_eq!(*trace.lock().unwrap(), vec![3, 2, 1]);
    elapsed
}

#[test]
#[ignore = "speed test: run tools/run-local-tests.py --speed"]
fn task_timeout_of_30ms_aborts_under_250ms() {
    let elapsed_ms = time_out_sleeping_task().as_millis();
    println!("task with a 30 ms timeout: {elapsed_ms} ms");
    assert!(
        elapsed_ms < 250,
        "timeout must abort promptly (< 250ms), took {elapsed_ms}ms"
    );
}

#[test]
fn task_timeout_cancels_slow_task_runs_lifo_defers_and_leaks_zero_memory() {
    time_out_sleeping_task();

    // Fast task succeeds within timeout budget
    let fast = task_timeout(HANG, |ctx| {
        assert!(ctx.sleep_ms(5));
        99
    });
    assert_eq!(fast, Ok(99));
}

#[test]
fn nested_task_scope_propagates_cancellation_to_grandchildren() {
    let cleaned = Arc::new(Mutex::new(Vec::new()));
    let c_grand = Arc::clone(&cleaned);
    let c_child = Arc::clone(&cleaned);

    let root = CancelToken::new();
    let root_for_canceller = root.clone();

    task_scope_with_token(root, |outer, _| {
        let _canceller = outer.spawn(move |ctx| {
            let _ = ctx.sleep_ms(20);
            root_for_canceller.cancel();
        });

        let inner_done = outer.spawn(move |ctx| {
            ctx.defer(move || c_child.lock().unwrap().push("child_cleaned"));
            task_scope_with_token(ctx.token(), |inner, _| {
                let g = inner.spawn(move |gctx| {
                    gctx.defer(move || c_grand.lock().unwrap().push("grandchild_cleaned"));
                    let _ = gctx.sleep_ms(1_000);
                });
                let _ = g.await_value();
            });
        });

        let _ = inner_done.await_value();
    });

    let events = cleaned.lock().unwrap().clone();
    assert_eq!(events, vec!["grandchild_cleaned", "child_cleaned"]);
}

struct TwoStepCoroutine {
    state: u8,
    acc: i64,
    cancel_at_step: Option<u8>,
    trace: Arc<Mutex<Vec<&'static str>>>,
}

impl Coroutine for TwoStepCoroutine {
    type Output = i64;

    fn poll(&mut self, ctx: &mut TaskContext) -> Poll<Self::Output> {
        match self.state {
            0 => {
                let t = Arc::clone(&self.trace);
                ctx.defer(move || t.lock().unwrap().push("coro:defer_0"));
                self.acc += 10;
                self.state = 1;
                if self.cancel_at_step == Some(1) {
                    ctx.cancel();
                }
                Poll::Pending
            }
            1 => {
                let t = Arc::clone(&self.trace);
                ctx.defer(move || t.lock().unwrap().push("coro:defer_1"));
                self.acc += 32;
                self.state = 2;
                Poll::Pending
            }
            _ => Poll::Ready(self.acc),
        }
    }
}

#[test]
fn coroutine_poll_state_machine_completion_cancellation_and_c_abi() {
    // 1. Normal completion across 2 suspension points + LIFO defers
    let trace_ok = Arc::new(Mutex::new(Vec::new()));
    let mut ctx_ok = TaskContext::new(CancelToken::new());
    let out = block_on(
        TwoStepCoroutine {
            state: 0,
            acc: 0,
            cancel_at_step: None,
            trace: Arc::clone(&trace_ok),
        },
        &mut ctx_ok,
    );
    assert_eq!(out, Ok(42));
    assert_eq!(
        *trace_ok.lock().unwrap(),
        vec!["coro:defer_1", "coro:defer_0"]
    );

    // 2. Mid-suspension cancellation unwinds active defers cleanly
    let trace_cancel = Arc::new(Mutex::new(Vec::new()));
    let mut ctx_cancel = TaskContext::new(CancelToken::new());
    let out_c = block_on(
        TwoStepCoroutine {
            state: 0,
            acc: 0,
            cancel_at_step: Some(1),
            trace: Arc::clone(&trace_cancel),
        },
        &mut ctx_cancel,
    );
    assert_eq!(out_c, Err(TaskError::Cancelled));
    assert_eq!(*trace_cancel.lock().unwrap(), vec!["coro:defer_0"]);

    // 3. C-ABI scope handle lifecycle
    unsafe {
        let scope = avocet_task_scope_enter();
        assert_eq!(avocet_task_is_cancelled(scope), 0);
        assert_eq!(avocet_task_sleep_ms(scope, 1), 1);
        avocet_task_scope_cancel(scope);
        assert_eq!(avocet_task_is_cancelled(scope), 1);
        assert_eq!(avocet_task_sleep_ms(scope, 500), 0);
        avocet_task_scope_exit(scope);
    }
}
