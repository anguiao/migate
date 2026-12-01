use super::super::{ConfigurationRetry, run_lifecycle, serve_instances};
use super::{
    Advertisement, AppSource, BridgeOptions, Cell, Management, Rc, StartupGate, Store,
    WaitingDeadline, block_on, future, outlet, status,
};

fn on_matter_stack<F: std::future::Future<Output = ()>>(
    scenario: impl FnOnce() -> F + Send + 'static,
) {
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(move || block_on(scenario()))
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn configuration_retries_back_off_to_one_minute_and_restart_after_new_input() {
    use std::time::{Duration, Instant};
    let mut now = Instant::now();
    assert_eq!(
        ConfigurationRetry::new(true, now).at,
        Some(now + Duration::from_secs(1))
    );
    let mut retry = ConfigurationRetry::new(false, now);
    assert!(retry.at.is_none());
    for seconds in [1, 2, 4, 8, 16, 32, 60, 60] {
        retry.failed(now);
        now += Duration::from_secs(seconds);
        assert_eq!(retry.at, Some(now));
    }
    retry.restart_delay();
    retry.failed(now);
    assert_eq!(retry.at, Some(now + Duration::from_secs(1)));
}

#[test]
fn a_configuration_prepare_or_apply_failure_retries_the_same_pending_change() {
    on_matter_stack(|| async {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path()).unwrap();
        let identity = store.load_identity().unwrap();
        let status = status(&store);
        let source = AppSource::new(&store, Some(outlet()));
        source.confirm_all();
        let app = Rc::new(crate::app::App::open(source.handle.clone(), store.clone()));
        let management = Management::new(&status);
        let waiting = event_listener::Event::new();
        let gate_entered = waiting.listen();
        let gate = StartupGate::until(WaitingDeadline(waiting));
        let mut advertisement = Advertisement::new(0);
        let controller = async {
            gate_entered.await;
            let db = rusqlite::Connection::open(store.path()).unwrap();
            for (label, inject, restore) in [
                (
                    "Plan retry",
                    "ALTER TABLE publication_revocation RENAME TO hidden_revocations",
                    "ALTER TABLE hidden_revocations RENAME TO publication_revocation",
                ),
                (
                    "Apply retry",
                    "CREATE TRIGGER reject_save BEFORE UPDATE ON bridge_configuration BEGIN SELECT RAISE(ABORT, 'injected'); END",
                    "DROP TRIGGER reject_save",
                ),
            ] {
                db.execute_batch(inject).unwrap();
                source.directory_name(outlet().key(), label);
                let committed = app.committed.listen();
                source.stage();
                while app.failure().is_none() {
                    future::yield_now().await;
                }
                assert!(app.pending());
                assert_ne!(
                    app.current().configuration.descriptions[0].name.as_deref(),
                    Some(label)
                );
                db.execute_batch(restore).unwrap();
                committed.await;
                assert_eq!(
                    app.current().configuration.descriptions[0].name.as_deref(),
                    Some(label)
                );
                assert!(app.failure().is_none());
                assert!(!app.pending());
            }
            Ok(())
        };
        let run = run_lifecycle(
            BridgeOptions {
                store: &store,
                identity: &identity,
                status: &status,
                port: 0,
            },
            async { Ok((app.clone(), gate)) },
            future::pending(),
            &management,
            &mut advertisement,
            controller,
            |_| Ok(()),
        );
        future::or(run, async {
            async_io::Timer::after(std::time::Duration::from_secs(10)).await;
            Err("configuration retry timed out".into())
        })
        .await
        .unwrap();
    });
}

#[test]
fn stop_error_and_rebuild_propagate_the_original_matter_callback_failure() {
    #[derive(Clone, Copy)]
    enum Exit {
        Stop,
        Error,
        Rebuild,
    }
    on_matter_stack(|| async {
        for exit in [Exit::Stop, Exit::Error, Exit::Rebuild] {
            let directory = tempfile::tempdir().unwrap();
            let store = Store::open(directory.path()).unwrap();
            let identity = store.load_identity().unwrap();
            let status = status(&store);
            let source = AppSource::new(&store, Some(outlet()));
            source.confirm_all();
            let app = Rc::new(crate::app::App::open(source.handle.clone(), store.clone()));
            let management = Management::new(&status);
            management.publish(app.clone());
            let waiting = event_listener::Event::new();
            let gate_entered = waiting.listen();
            let gate = StartupGate::until(WaitingDeadline(waiting));
            let mut advertisement = Advertisement::new(0);
            let write = std::cell::RefCell::new(None::<Box<dyn FnOnce()>>);
            let count = Cell::new(0);
            let make_bridge = || {
                count.set(count.get() + 1);
                assert_eq!(
                    count.get(),
                    1,
                    "a persistence failure must stop the rebuild"
                );
                let bridge = crate::matter::Bridge::new(&store, &identity, app.clone());
                *write.borrow_mut() = Some(Box::new(bridge.persistence_write_for_test(42)));
                bridge
            };
            let signal = Box::pin(async {
                gate_entered.await;
                rusqlite::Connection::open(store.path()).unwrap().execute_batch(
                    "CREATE TRIGGER reject_callback BEFORE INSERT ON blobs WHEN NEW.key = 42 BEGIN SELECT RAISE(ABORT, 'callback'); END").unwrap();
                write.borrow_mut().take().unwrap()();
                match exit {
                    Exit::Stop => Ok(()),
                    Exit::Error => Err("terminal stopped".into()),
                    Exit::Rebuild => {
                        source.describe(
                            crate::device::PhysicalDeviceDescription::new(
                                crate::device::DeviceKey::new("xiaomi", "second"),
                                "Second",
                                outlet().functions().to_vec(),
                            )
                            .unwrap(),
                        );
                        source.stage();
                        future::pending().await
                    }
                }
            });
            let run = serve_instances(
                &app,
                &gate,
                &management,
                &mut advertisement,
                (Box::pin(future::pending()), signal),
                |_| Ok(()),
                make_bridge,
            );
            let error = future::or(run, async {
                async_io::Timer::after(std::time::Duration::from_secs(5)).await;
                Err("timed out before releasing the Matter instance".into())
            })
            .await
            .unwrap_err();
            let error = error
                .downcast_ref::<crate::storage::StorageError>()
                .unwrap();
            assert_eq!(error.operation(), "write Matter data for key 42");
            assert_eq!(error.path(), store.path());
            if matches!(exit, Exit::Rebuild) {
                assert!(app.pending(), "the rebuild plan must have run");
            }
        }
    });
}
