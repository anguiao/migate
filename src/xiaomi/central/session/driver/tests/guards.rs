use super::*;

use serde_json::Value;
use std::{fmt::Debug, future::Future};

type Completion<T> = Box<dyn FnOnce(RequestOutcome<T>)>;

async fn verify_withdrawal<
    T: Debug + PartialEq + 'static,
    F: Future<Output = RequestOutcome<T>>,
>(
    initially_allowed: bool,
    late_reply: Value,
    submit: impl FnOnce(&SessionHandle, SendHooks, Completion<T>) -> F,
) {
    let (handle, mut driver, budget, written) = rig();
    let allowed = Rc::new(Cell::new(initially_allowed));
    let checks = Rc::new(Cell::new(0));
    let first_send = Rc::new(Cell::new(0));
    let callbacks = Rc::new(RefCell::new(Vec::new()));
    let observed = callbacks.clone();
    let receipt = submit(
        &handle,
        hooks(allowed.clone(), checks.clone(), first_send.clone()),
        Box::new(move |outcome| observed.borrow_mut().push(outcome)),
    );
    driver.drain_requests().unwrap();
    let mid = *driver.pending.keys().next().unwrap();
    if initially_allowed {
        write_ready(&mut driver, &budget, 0).await;
        assert!(checks.get() > 0);
        assert_eq!(first_send.get(), 0);
        assert_eq!(written.get(), 0);
        assert!(callbacks.borrow().is_empty());
        allowed.set(false);
    }
    let previous_checks = checks.get();
    write_ready(&mut driver, &budget, usize::MAX).await;
    assert!(checks.get() > previous_checks);
    let expected = unsent(CentralError::Withdrawn);
    assert_eq!(receipt.await, expected);
    assert_eq!(
        callbacks.borrow().as_slice(),
        std::slice::from_ref(&expected)
    );
    assert_eq!(first_send.get(), 0);
    assert_eq!(written.get(), 0);
    assert!(driver.output.is_empty());
    assert!(driver.pending.is_empty());
    assert!(driver.publications.is_empty());
    assert_eq!(handle.shared.outstanding.get(), 0);
    reply(&mut driver, mid, late_reply);
    driver.finish_all(CentralError::Cancelled);
    assert_eq!(callbacks.borrow().len(), 1);
    assert_eq!(handle.shared.outstanding.get(), 0);
}

#[test]
fn guarded_reads_and_writes_withdraw_before_sending_and_after_a_pending_poll() {
    block_on(async {
        for initially_allowed in [false, true] {
            verify_withdrawal(
                initially_allowed,
                json!({"value":false}),
                |handle, hooks, callback| {
                    read_value_guarded(
                        handle,
                        "target",
                        BINDING,
                        Duration::from_secs(6),
                        hooks,
                        callback,
                    )
                },
            )
            .await;
            verify_withdrawal(
                initially_allowed,
                json!({"result":[{"did":"target","siid":2,"piid":1,"code":0}]}),
                |handle, hooks, callback| {
                    handle.set_properties_guarded(
                        "target",
                        &[(BINDING, json!(50))],
                        hooks,
                        callback,
                    )
                },
            )
            .await;
        }
    });
}

async fn verify_first_send<
    T: Debug + PartialEq + 'static,
    F: Future<Output = RequestOutcome<T>>,
>(
    body: Value,
    value: T,
    submit: impl FnOnce(&SessionHandle, SendHooks, Completion<T>) -> F,
) {
    let (handle, mut driver, budget, written) = rig();
    let allowed = Rc::new(Cell::new(true));
    let checks = Rc::new(Cell::new(0));
    let first_send = Rc::new(Cell::new(0));
    let callbacks = Rc::new(RefCell::new(Vec::new()));
    let observed = callbacks.clone();
    let receipt = submit(
        &handle,
        hooks(allowed.clone(), checks.clone(), first_send.clone()),
        Box::new(move |outcome| observed.borrow_mut().push(outcome)),
    );
    driver.drain_requests().unwrap();
    let mid = *driver.pending.keys().next().unwrap();
    write_ready(&mut driver, &budget, 0).await;
    assert_eq!(first_send.get(), 0);
    write_ready(&mut driver, &budget, 3).await;
    assert_eq!(written.get(), 3);
    assert_eq!(first_send.get(), 1);
    assert_eq!(driver.pending[&mid].stage, RequestStage::MayHaveBeenSent);
    let committed_checks = checks.get();
    allowed.set(false);
    write_ready(&mut driver, &budget, 2).await;
    write_ready(&mut driver, &budget, usize::MAX).await;
    assert!(written.get() > 5);
    assert_eq!(checks.get(), committed_checks);
    assert_eq!(first_send.get(), 1);
    assert!(callbacks.borrow().is_empty());
    reply(&mut driver, mid, body);
    let expected = RequestOutcome {
        result: Ok(value),
        stage: RequestStage::BusinessResult,
        timeout: None,
    };
    assert_eq!(receipt.await, expected);
    assert_eq!(
        callbacks.borrow().as_slice(),
        std::slice::from_ref(&expected)
    );
    assert_eq!(handle.shared.outstanding.get(), 0);
}

#[test]
fn guarded_reads_and_writes_lock_the_decision_and_report_first_send_once() {
    block_on(async {
        verify_first_send(
            json!({"did":"target","siid":2,"piid":1,"value":65535}),
            json!(65535),
            |handle, hooks, callback| {
                read_value_guarded(
                    handle,
                    "target",
                    BINDING,
                    Duration::from_secs(6),
                    hooks,
                    callback,
                )
            },
        )
        .await;
        verify_first_send(
            json!({"result":[{"did":"target","siid":2,"piid":1,"code":0}]}),
            (),
            |handle, hooks, callback| {
                handle.set_property_guarded("target", BINDING, true, hooks, callback)
            },
        )
        .await;
    });
}

#[test]
fn a_guard_cancellation_is_cancelled_rather_than_withdrawn() {
    block_on(async {
        let (handle, mut driver, budget, written) = rig();
        let callbacks = Rc::new(Cell::new(0));
        let first_send = Rc::new(Cell::new(0));
        let sent = first_send.clone();
        let write = handle.set_property_guarded(
            "target",
            BINDING,
            true,
            SendHooks::new(|| SendDecision::Cancel, move || sent.set(sent.get() + 1)),
            count_result(&callbacks),
        );
        driver.drain_requests().unwrap();
        write_ready(&mut driver, &budget, usize::MAX).await;
        assert_eq!(write.await, unsent(CentralError::Cancelled));
        assert_eq!(callbacks.get(), 1);
        assert_eq!(first_send.get(), 0);
        assert_eq!(written.get(), 0);
        assert_eq!(handle.shared.outstanding.get(), 0);
        assert!(driver.pending.is_empty());
        assert!(driver.publications.is_empty());
        driver.finish_all(CentralError::Cancelled);
        assert_eq!(callbacks.get(), 1);
    });
}
