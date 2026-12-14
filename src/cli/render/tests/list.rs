use super::*;
use crate::app::catalog::Issue;

fn sample() -> DeviceList {
    let mut a = lamp("客厅");
    a.issues.push(Issue::Read("timeout".into()));
    let mut b = lamp("Room");
    b.did = "23456".into();
    b.functions[0].name = "Bedroom".into();
    DeviceList {
        devices: vec![a, b],
        counts: Counts {
            total: 2,
            available: 2,
            issues: 1,
            ..Default::default()
        },
    }
}

#[test]
fn styling_does_not_change_where_issues_wrap() {
    let mut t = Terminal {
        width: 49,
        ..terminal()
    };
    let colored = t.list(&sample(), false);
    t.color = false;
    let plain = t.list(&sample(), false);
    assert!(plain.contains("Light · Read: timeout"));
    assert_eq!(
        colored.replace("\x1b[32m", "").replace("\x1b[0m", ""),
        plain
    );
}

#[test]
fn expanded_values_align_by_display_cells() {
    let t = Terminal {
        color: false,
        ..terminal()
    };
    let text = t.list(&sample(), true);
    let offsets = text
        .lines()
        .filter_map(|line| line.split_once("On ·").map(|(prefix, _)| prefix.width()))
        .collect::<Vec<_>>();
    assert_eq!(offsets.len(), 2);
    assert_eq!(offsets[0], offsets[1], "{text}");
    assert!(text.ends_with("2 devices"));
}

#[test]
fn wrapped_function_name_only_uses_its_own_line_for_layout() {
    let mut list = sample();
    let f = &mut list.devices[0].functions[0];
    f.name = "客厅灯".into();
    f.state = State::Power(Some(true));
    f.id = "relay:100".into();
    f.kind = "relay".into();
    let t = Terminal {
        width: 14,
        color: false,
        ..terminal()
    };
    let text = t.list(&list, true);
    assert!(text.contains("  relay:100\n    客厅灯  On"), "{text}");
}

#[test]
fn compact_footer_counts_each_filtered_device_once() {
    let mut list = sample();
    list.devices[1].status = Availability::Unavailable;
    list.counts.available = 1;
    list.counts.unavailable = 1;
    assert!(
        terminal()
            .list(&list, false)
            .ends_with("2 devices · 1 available · 1 unavailable")
    );
}
