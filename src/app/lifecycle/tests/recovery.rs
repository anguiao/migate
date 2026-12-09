use super::super::{ConfigurationRetry, run_lifecycle, serve_instance};
use super::{
    Advertisement, AppSource, BridgeOptions, Management, Rc, StartupGate, Store, WaitingDeadline,
    block_on, future, outlet, status,
};
use crate::storage::tests::database::open_database;
use diesel::connection::SimpleConnection;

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
fn a_configuration_apply_failure_retries_the_same_pending_change() {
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
            let mut db = open_database(store.path());
            let label = "Apply retry";
            db.batch_execute(
                "CREATE TRIGGER reject_save BEFORE UPDATE ON device_admission BEGIN SELECT RAISE(ABORT, 'injected'); END",
            ).unwrap();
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
            db.batch_execute("DROP TRIGGER reject_save").unwrap();
            committed.await;
            assert_eq!(
                app.current().configuration.descriptions[0].name.as_deref(),
                Some(label)
            );
            assert!(app.failure().is_none());
            assert!(!app.pending());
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
fn committed_removal_rebuilds_even_when_another_admission_cannot_be_planned() {
    on_matter_stack(|| async {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path()).unwrap();
        let identity = store.load_identity().unwrap();
        let outlet = outlet();
        drop(AppSource::new(&store, Some(outlet.clone())));
        let mut saved = store.devices().load_configuration().unwrap();
        saved.max_endpoint = 65_534;
        crate::storage::tests::fixtures::save(&store, &saved);
        let source = AppSource::new(&store, None);
        let app = Rc::new(crate::app::App::open(source.handle.clone(), store.clone()));
        let bridge = crate::matter::Bridge::new(&store, &identity, app.clone());
        let gate = StartupGate::new(super::super::INITIAL_READ_LIMIT);
        let mut retry = ConfigurationRetry::new(app.pending(), std::time::Instant::now());
        let mut run = std::pin::pin!(serve_instance(
            &app,
            &gate,
            &bridge,
            &mut retry,
            future::pending(),
            future::pending(),
            future::pending(),
        ));
        assert!(future::poll_once(run.as_mut()).await.is_none());

        let pending = crate::device::DeviceKey::new("xiaomi", "pending");
        source.describe(
            crate::device::PhysicalDeviceDescription::new(
                pending.clone(),
                "Pending",
                outlet.functions().to_vec(),
            )
            .unwrap(),
        );
        source.remove(&outlet.key().id).unwrap();
        let next_source = future::or(run, async {
            async_io::Timer::after(std::time::Duration::from_secs(5)).await;
            panic!("committed removal did not request a rebuild");
        })
        .await
        .unwrap();
        assert!(next_source.is_some());
        let current = store.devices().load_configuration().unwrap();
        assert_eq!(current.root_version, saved.root_version + 1);
        assert!(current.device(outlet.key()).is_none());
        assert!(!current.admitted(&pending));
        assert!(
            app.failure()
                .unwrap()
                .contains("endpoint numbers are exhausted for pending")
        );
        assert!(app.matter_configuration().entries.is_empty());
    });
}

#[test]
fn stop_error_and_rebuild_propagate_the_original_matter_callback_failure() {
    #[derive(Clone, Copy, Debug)]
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
            let source = AppSource::new(&store, Some(outlet()));
            source.confirm_all();
            let app = Rc::new(crate::app::App::open(source.handle.clone(), store.clone()));
            let bridge = crate::matter::Bridge::new(&store, &identity, app.clone());
            let gate = StartupGate::new(super::super::INITIAL_READ_LIMIT);
            let mut retry = ConfigurationRetry::new(app.pending(), std::time::Instant::now());
            let (stop, stopped) = flume::bounded(1);
            // Keep the runner pending so only the selected exit can surface the error.
            let mut run = std::pin::pin!(serve_instance(
                &app,
                &gate,
                &bridge,
                &mut retry,
                future::pending(),
                Box::pin(async { stopped.recv_async().await.unwrap() }),
                future::pending(),
            ));
            assert!(future::poll_once(run.as_mut()).await.is_none());
            open_database(store.path()).batch_execute(
                "CREATE TRIGGER reject_callback BEFORE INSERT ON blobs WHEN NEW.key = 42 BEGIN SELECT RAISE(ABORT, 'callback'); END",
            ).unwrap();
            bridge.write_test_blob(42).unwrap_err();
            match exit {
                Exit::Stop => stop.send(Ok(())).unwrap(),
                Exit::Error => stop.send(Err("terminal stopped".into())).unwrap(),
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
                }
            }
            let error = future::or(run, async {
                async_io::Timer::after(std::time::Duration::from_secs(5)).await;
                panic!("timed out waiting for {exit:?}");
            })
            .await
            .expect_err("the Matter write failure must stop the lifecycle");
            let error = error
                .downcast_ref::<crate::storage::StorageError>()
                .expect("the original storage error must take precedence");
            assert_eq!(error.operation(), "write Matter data for key 42");
            assert_eq!(error.path(), store.path());
            if matches!(exit, Exit::Rebuild) {
                assert!(
                    app.pending(),
                    "the rebuild must not commit after a storage failure"
                );
            }
        }
    });
}
