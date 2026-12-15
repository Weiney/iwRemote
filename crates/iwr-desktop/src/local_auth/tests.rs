use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use super::{parse_fake_local_auth, LocalAuthManager, LocalAuthResponse, GRACE_TTL};

#[test]
fn grace_lease_hits_within_ttl_and_expires_after_60s() {
    let mgr = LocalAuthManager::new();
    let t0 = Instant::now();
    let prompts = AtomicUsize::new(0);

    let r1 = mgr.authenticate_at(Some("sess-1"), Some("fp-alpha"), t0, || {
        prompts.fetch_add(1, Ordering::SeqCst);
        LocalAuthResponse::ok()
    });
    assert!(r1.ok);
    assert_eq!(prompts.load(Ordering::SeqCst), 1);

    // Within 60s grace window: hits cached lease without prompting.
    let r2 = mgr.authenticate_at(
        Some(" sess-1 "),
        Some(" fp-alpha "),
        t0 + Duration::from_secs(59),
        || {
            prompts.fetch_add(1, Ordering::SeqCst);
            LocalAuthResponse::ok()
        },
    );
    assert!(r2.ok);
    assert_eq!(prompts.load(Ordering::SeqCst), 1);

    // At exact 60s boundary (>= GRACE_TTL): expired, must re-prompt.
    let r3 = mgr.authenticate_at(Some("sess-1"), Some("fp-alpha"), t0 + GRACE_TTL, || {
        prompts.fetch_add(1, Ordering::SeqCst);
        LocalAuthResponse::err("canceled", None)
    });
    assert!(!r3.ok);
    assert_eq!(r3.error, Some("canceled"));
    assert_eq!(prompts.load(Ordering::SeqCst), 2);
}

#[test]
fn grace_lease_isolates_targets_sessions_and_failed_attempts() {
    let mgr = LocalAuthManager::new();
    let t0 = Instant::now();
    let prompts = AtomicUsize::new(0);

    // Failed auth does not populate lease.
    let fail = mgr.authenticate_at(Some("sess-1"), Some("fp-a"), t0, || {
        prompts.fetch_add(1, Ordering::SeqCst);
        LocalAuthResponse::err("failed", None)
    });
    assert!(!fail.ok);

    // Missing sessionScopeId or targetKey never caches a lease.
    let no_scope = mgr.authenticate_at(None, Some("fp-a"), t0, || {
        prompts.fetch_add(1, Ordering::SeqCst);
        LocalAuthResponse::ok()
    });
    assert!(no_scope.ok);
    let no_target = mgr.authenticate_at(Some("sess-1"), Some("  "), t0, || {
        prompts.fetch_add(1, Ordering::SeqCst);
        LocalAuthResponse::ok()
    });
    assert!(no_target.ok);
    assert_eq!(prompts.load(Ordering::SeqCst), 3);

    // Grant lease on (sess-1, fp-a).
    let ok_a = mgr.authenticate_at(Some("sess-1"), Some("fp-a"), t0, || {
        prompts.fetch_add(1, Ordering::SeqCst);
        LocalAuthResponse::ok()
    });
    assert!(ok_a.ok);
    assert_eq!(prompts.load(Ordering::SeqCst), 4);

    // Different targetKey must prompt.
    let ok_b = mgr.authenticate_at(
        Some("sess-1"),
        Some("fp-b"),
        t0 + Duration::from_secs(5),
        || {
            prompts.fetch_add(1, Ordering::SeqCst);
            LocalAuthResponse::ok()
        },
    );
    assert!(ok_b.ok);
    assert_eq!(prompts.load(Ordering::SeqCst), 5);

    // Different sessionScopeId must prompt.
    let ok_s2 = mgr.authenticate_at(
        Some("sess-2"),
        Some("fp-a"),
        t0 + Duration::from_secs(5),
        || {
            prompts.fetch_add(1, Ordering::SeqCst);
            LocalAuthResponse::ok()
        },
    );
    assert!(ok_s2.ok);
    assert_eq!(prompts.load(Ordering::SeqCst), 6);
}

#[test]
fn clear_session_removes_matching_scope_or_all_leases() {
    let mgr = LocalAuthManager::new();
    let t0 = Instant::now();
    let prompts = AtomicUsize::new(0);

    for (sid, tk) in [("s1", "a"), ("s1", "b"), ("s2", "a")] {
        let res = mgr.authenticate_at(Some(sid), Some(tk), t0, || {
            prompts.fetch_add(1, Ordering::SeqCst);
            LocalAuthResponse::ok()
        });
        assert!(res.ok);
    }
    assert_eq!(prompts.load(Ordering::SeqCst), 3);

    mgr.clear_session(Some(" s1 "));

    // s2|a remains cached; s1|a and s1|b must re-prompt.
    let s2_hit = mgr.authenticate_at(Some("s2"), Some("a"), t0 + Duration::from_secs(10), || {
        prompts.fetch_add(1, Ordering::SeqCst);
        LocalAuthResponse::ok()
    });
    assert!(s2_hit.ok);
    assert_eq!(prompts.load(Ordering::SeqCst), 3);

    let s1_miss = mgr.authenticate_at(Some("s1"), Some("a"), t0 + Duration::from_secs(10), || {
        prompts.fetch_add(1, Ordering::SeqCst);
        LocalAuthResponse::ok()
    });
    assert!(s1_miss.ok);
    assert_eq!(prompts.load(Ordering::SeqCst), 4);

    // Empty or None clears everything.
    mgr.clear_session(Some("   "));
    let s2_miss = mgr.authenticate_at(Some("s2"), Some("a"), t0 + Duration::from_secs(11), || {
        prompts.fetch_add(1, Ordering::SeqCst);
        LocalAuthResponse::ok()
    });
    assert!(s2_miss.ok);
    assert_eq!(prompts.load(Ordering::SeqCst), 5);
}

#[test]
fn wildcard_session_lease_satisfies_fingerprint_unlock_and_isolates_sessions() {
    let mgr = LocalAuthManager::new();
    let t0 = Instant::now();
    let prompt_calls = AtomicUsize::new(0);

    // Pre-handshake IP-only connect prompts once and records "sess-1|*".
    let connect_res = mgr.authenticate_at(Some("sess-1"), Some("*"), t0, || {
        prompt_calls.fetch_add(1, Ordering::SeqCst);
        LocalAuthResponse::ok()
    });
    assert!(connect_res.ok);
    assert_eq!(prompt_calls.load(Ordering::SeqCst), 1);

    // Post-handshake remote OS auto-unlock within 60s reuses "sess-1|*" without prompting.
    let unlock_res = mgr.authenticate_at(
        Some("sess-1"),
        Some("a1b2c3d4e5f60718"),
        t0 + Duration::from_secs(10),
        || {
            prompt_calls.fetch_add(1, Ordering::SeqCst);
            LocalAuthResponse::ok()
        },
    );
    assert!(unlock_res.ok);
    assert_eq!(prompt_calls.load(Ordering::SeqCst), 1);

    // A different session does NOT match "sess-1|*" and prompts again.
    let other_sess_res = mgr.authenticate_at(
        Some("sess-2"),
        Some("a1b2c3d4e5f60718"),
        t0 + Duration::from_secs(10),
        || {
            prompt_calls.fetch_add(1, Ordering::SeqCst);
            LocalAuthResponse::ok()
        },
    );
    assert!(other_sess_res.ok);
    assert_eq!(prompt_calls.load(Ordering::SeqCst), 2);
}

#[test]
fn clear_session_invalidates_wildcard_lease_immediately() {
    let mgr = LocalAuthManager::new();
    let t0 = Instant::now();
    let prompt_calls = AtomicUsize::new(0);

    let connect_res = mgr.authenticate_at(Some("sess-1"), Some("*"), t0, || {
        prompt_calls.fetch_add(1, Ordering::SeqCst);
        LocalAuthResponse::ok()
    });
    assert!(connect_res.ok);
    assert_eq!(prompt_calls.load(Ordering::SeqCst), 1);

    mgr.clear_session(Some("sess-1"));

    let reauth_res = mgr.authenticate_at(
        Some("sess-1"),
        Some("a1b2c3d4e5f60718"),
        t0 + Duration::from_secs(5),
        || {
            prompt_calls.fetch_add(1, Ordering::SeqCst);
            LocalAuthResponse::ok()
        },
    );
    assert!(reauth_res.ok);
    assert_eq!(prompt_calls.load(Ordering::SeqCst), 2);
}

#[test]
fn fake_local_auth_parser_maps_known_values() {
    assert_eq!(parse_fake_local_auth("allow"), Some(LocalAuthResponse::ok()));
    assert_eq!(
        parse_fake_local_auth("cancel").and_then(|r| r.error),
        Some("canceled")
    );
    assert_eq!(
        parse_fake_local_auth("fail").and_then(|r| r.error),
        Some("failed")
    );
    assert_eq!(
        parse_fake_local_auth("not_configured").and_then(|r| r.error),
        Some("not_configured")
    );
    assert_eq!(parse_fake_local_auth("unknown"), None);
}

#[test]
fn concurrent_authenticate_requests_coalesce_into_single_prompt() {
    use std::sync::{Arc, Barrier};

    let mgr = Arc::new(LocalAuthManager::new());
    let t0 = Instant::now();
    let prompt_calls = Arc::new(AtomicUsize::new(0));
    let barrier = Arc::new(Barrier::new(2));

    let mut handles = Vec::new();
    for _ in 0..2 {
        let mgr_c = Arc::clone(&mgr);
        let calls_c = Arc::clone(&prompt_calls);
        let bar_c = Arc::clone(&barrier);
        handles.push(std::thread::spawn(move || {
            bar_c.wait();
            mgr_c.authenticate_at(Some("sess-concurrent"), Some("fp-concurrent"), t0, || {
                calls_c.fetch_add(1, Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(40));
                LocalAuthResponse::ok()
            })
        }));
    }

    for h in handles {
        let res = h.join().expect("auth thread");
        assert!(res.ok);
    }
    assert_eq!(prompt_calls.load(Ordering::SeqCst), 1);
}
