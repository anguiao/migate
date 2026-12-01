use super::{
    color::{self, Task as ColorTask},
    level::Task,
};

mod lifecycle;

#[test]
fn level_trajectories_sample_elapsed_time_and_finish_at_their_deadlines() {
    let task = Task::MoveTo {
        start: 1,
        target: 254,
        transition_ms: 100,
    };
    assert_eq!(task.frame(0), (1, false));
    assert_eq!(task.frame(20).0, 51);
    assert!(!task.frame(99).1);
    assert_eq!(task.frame(100), (254, true));
    let task = Task::Move {
        start: 100,
        target: 254,
        rate: 10,
    };
    assert_eq!(task.frame(1000).0, 110);
    assert_eq!(task.frame(2000).0, 120);
    assert_eq!(task.frame(15_400), (254, true));
    let down = Task::Move {
        start: 105,
        target: 100,
        rate: 3,
    };
    assert_eq!(down.duration(), 1667);
    assert_eq!(down.frame(1666), (101, false));
    assert_eq!(down.frame(1667), (100, true));
    let instant = Task::MoveTo {
        start: 10,
        target: 1,
        transition_ms: 0,
    };
    assert_eq!(instant.frame(0), (1, true));
}

#[test]
fn long_color_move_saturates_at_the_xy_boundary() {
    let task = ColorTask::XyMove {
        start_x: 0,
        start_y: 0,
        rate_x: 1,
        rate_y: 0,
        maximum: 65279,
    };
    assert_eq!(task.duration(), 65279000);
    assert_eq!(task.frame(65_278_000), (color::Target::Xy(65278, 0), false));
    assert_eq!(task.frame(70_000_000), (color::Target::Xy(65279, 0), true));
    let diagonal = ColorTask::XyMove {
        start_x: 3,
        start_y: 7,
        rate_x: -2,
        rate_y: -1,
        maximum: 65_279,
    };
    assert_eq!(diagonal.frame(3000), (color::Target::Xy(0, 4), false));
    assert_eq!(diagonal.frame(8000), (color::Target::Xy(0, 0), true));
}

#[test]
fn ct_motion_outside_caller_bounds_never_reverses_or_jumps_on_first_frame() {
    let up = ColorTask::TemperatureMove {
        start: 250,
        rate_per_sec: 10,
        min: 150,
        max: 200,
    };
    assert_eq!(up.duration(), 0);
    assert_eq!(up.frame(0), (color::Target::Temperature(250), true));
    let down = ColorTask::TemperatureMove {
        start: 100,
        rate_per_sec: -10,
        min: 150,
        max: 200,
    };
    assert_eq!(down.duration(), 0);
    assert_eq!(down.frame(0), (color::Target::Temperature(100), true));
    let entering = ColorTask::TemperatureMove {
        start: 100,
        rate_per_sec: 10,
        min: 150,
        max: 200,
    };
    assert_eq!(entering.frame(0), (color::Target::Temperature(100), false));
    assert_eq!(
        entering.frame(10000),
        (color::Target::Temperature(200), true)
    );
}
