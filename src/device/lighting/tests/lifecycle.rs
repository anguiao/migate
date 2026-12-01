use crate::device::lighting::{
    ActionPlan, FramePower, Scheduler, Task, Units, clock::Clock, level,
};
use crate::device::{
    Availability, CommandReceiver, DeviceKey, DeviceRequest, Function, FunctionDescription,
    FunctionKind, LightDimension, LightPatch, LightProfile, PhysicalDevice,
    PhysicalDeviceDescription, Rgb, TemperatureInterval,
};
use futures_lite::future::{block_on, poll_once};
use std::{cell::Cell, future::Future, pin::Pin, rc::Rc};

/// Test-only unit seam: the real level conversion lives at the Matter boundary.
fn brightness(level: u8) -> f64 {
    1.0 + (level as f64 - 1.0) * 99.0 / 253.0
}

fn temperature(mireds: u16) -> f64 {
    1_000_000.0 / mireds as f64
}

#[derive(Default)]
struct TestClock {
    millis: Cell<u64>,
    changed: event_listener::Event,
}

impl TestClock {
    fn set(&self, millis: u64) {
        self.millis.set(millis);
        self.changed.notify(usize::MAX);
    }
}

impl Clock for TestClock {
    fn now(&self) -> u64 {
        self.millis.get()
    }
    fn wait_until(&self, deadline: u64) -> Pin<Box<dyn Future<Output = ()> + '_>> {
        Box::pin(async move {
            loop {
                let changed = self.changed.listen();
                if self.now() >= deadline {
                    return;
                }
                changed.await;
            }
        })
    }
}

fn temperature_interval() -> TemperatureInterval {
    TemperatureInterval::new(2700, 6500).unwrap()
}

fn light_device() -> (Function, CommandReceiver) {
    let description = PhysicalDeviceDescription::new(
        DeviceKey::new("test", "shared-light"),
        "Shared Light",
        vec![FunctionDescription {
            id: "main".into(),
            label: "Main light".into(),
            kind: FunctionKind::Light(LightProfile::ColorTemperature(temperature_interval())),
        }],
    )
    .unwrap();
    let (device, mut receivers) = PhysicalDevice::new(description);
    device.set_availability(Availability::Available);
    (device.functions()[0].clone(), receivers.remove(0))
}

async fn next_light(receiver: &mut CommandReceiver) -> crate::device::LightRequest {
    match receiver.next_operation().await.unwrap() {
        DeviceRequest::Light(request) => request,
        _ => panic!("expected lighting frame"),
    }
}

fn level_task() -> Task {
    Task::Level(level::Task::MoveTo {
        start: 1,
        target: 254,
        transition_ms: 100,
    })
}

fn action_plan() -> ActionPlan {
    ActionPlan {
        task: level_task(),
        units: Units {
            brightness,
            temperature,
            xy: |_, _| Rgb {
                red: 255,
                green: 255,
                blue: 255,
            },
            hs: |_| Rgb {
                red: 255,
                green: 255,
                blue: 255,
            },
        },
        power: FramePower::default(),
        retain_hs: None,
    }
}

#[test]
fn delayed_receipt_keeps_the_original_deadline() {
    let (function, mut receiver) = light_device();
    let clock = Rc::new(TestClock::default());
    let scheduler = Scheduler::new(function.clone(), clock.clone());
    function
        .observe_light(LightPatch {
            power: Some(true),
            brightness_percent: Some(1.0),
            ..Default::default()
        })
        .unwrap();
    block_on(async {
        // A receipt delayed past the deadline must not restart the trajectory:
        // the engine advances to the original final frame directly.
        let action = scheduler.begin(action_plan()).unwrap();
        let first = next_light(&mut receiver).await;
        assert_eq!(first.target.brightness_percent(), Some(1.0));
        assert!(!first.final_frame);
        first.mark_sent().unwrap();
        clock.set(250);
        first.accept().unwrap();
        scheduler.advance();
        let final_frame = next_light(&mut receiver).await;
        assert_eq!(final_frame.token, action.token());
        assert!(final_frame.final_frame);
        assert_eq!(final_frame.target.brightness_percent(), Some(100.0));
        assert_eq!(
            scheduler
                .observe(LightDimension::Brightness)
                .map(|observation| observation.remaining_ms),
            Some(0)
        );
        final_frame.mark_sent().unwrap();
        final_frame.accept().unwrap();
        action.ended().await.unwrap();
        assert!(poll_once(receiver.next_operation()).await.is_none());
    });
}

#[test]
fn externally_cancelled_tokens_suppress_all_remaining_frames() {
    let (function, mut receiver) = light_device();
    let clock = Rc::new(TestClock::default());
    let scheduler = Scheduler::new(function.clone(), clock.clone());
    function
        .observe_light(LightPatch {
            power: Some(true),
            brightness_percent: Some(1.0),
            ..Default::default()
        })
        .unwrap();
    block_on(async {
        // A canceled token must suppress every remaining frame, even after
        // its original deadline has passed.
        let action = scheduler.begin(action_plan()).unwrap();
        let first = next_light(&mut receiver).await;
        first.mark_sent().unwrap();
        first.accept().unwrap();
        action.accepted().await.unwrap();
        assert_eq!(
            scheduler
                .observe(LightDimension::Brightness)
                .map(|observation| observation.remaining_ms),
            Some(100)
        );
        function.stop_light(LightDimension::Brightness).unwrap();
        assert_eq!(
            action.ended().await,
            Err(crate::device::CommandError::Stopped)
        );
        clock.set(1000);
        scheduler.advance();
        assert!(poll_once(receiver.next_operation()).await.is_none());
        assert_eq!(
            scheduler
                .observe(LightDimension::Brightness)
                .map(|observation| observation.remaining_ms),
            None
        );
        assert!(!function.light_action_current(action.token()));
    });
}
