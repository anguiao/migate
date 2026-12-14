use super::Mode;
use clap::{Arg, ArgAction, ColorChoice, Command, builder::NonEmptyStringValueParser};
use std::fmt::Write;

const TYPES: [&str; 14] = [
    "outlet",
    "relay",
    "light",
    "curtain",
    "fan",
    "air-conditioner",
    "heater",
    "temperature",
    "humidity",
    "co2",
    "illuminance",
    "contact",
    "motion",
    "occupancy",
];

fn name(id: &'static str, help: &'static str) -> Arg {
    Arg::new(id)
        .help(help)
        .value_parser(NonEmptyStringValueParser::new())
}

fn device() -> Arg {
    name("DEVICE", "Device name or DID").required(true)
}

fn function() -> Arg {
    name(
        "FUNCTION",
        "Function name or stable identifier (omit for a unique match)",
    )
}

fn verbose() -> Arg {
    Arg::new("verbose")
        .long("verbose")
        .short('v')
        .action(ArgAction::SetTrue)
        .help("Include detailed diagnostics")
}

pub fn command(mode: Mode) -> Command {
    let prefix = if mode == Mode::Shell { "migate " } else { "" };
    let cmd = |name: &'static str, about: &'static str, examples: &str| {
        let mut text = String::from("Examples:");
        for example in examples.lines() {
            write!(text, "\n  {prefix}{example}").unwrap();
        }
        Command::new(name).about(about).after_help(text)
    };
    let mut root = Command::new("migate")
        .color(ColorChoice::Never)
        .disable_help_subcommand(true)
        .about("Manage the local MiGate bridge");
    if mode == Mode::Shell {
        root = root.version(env!("CARGO_PKG_VERSION"));
    } else {
        root = root.bin_name("");
    }
    let mut groups = String::new();
    let mut commands = Vec::new();
    let mut group = |title: &str, members: Vec<Command>| {
        writeln!(groups, "\n{title}:").unwrap();
        for c in members {
            writeln!(groups, "  {:10} {}", c.get_name(), c.get_about().unwrap()).unwrap();
            commands.push(c);
        }
    };
    group(
        "Queries",
        vec![
            cmd("status", "Check bridge health and readiness", "status -v").arg(verbose()),
            cmd(
                "list",
                "Find devices",
                "list --issues\nlist 客厅 --type light -e",
            )
            .arg(name("QUERY", "Part of a device name or DID"))
            .arg(
                Arg::new("type")
                    .long("type")
                    .value_name("TYPE")
                    .value_parser(TYPES)
                    .help("Filter by function type"),
            )
            .arg(
                Arg::new("issues")
                    .long("issues")
                    .action(ArgAction::SetTrue)
                    .help("Only include devices with issues"),
            )
            .arg(
                Arg::new("expand")
                    .long("expand")
                    .short('e')
                    .action(ArgAction::SetTrue)
                    .help("Show functions and readings"),
            ),
            cmd(
                "show",
                "Inspect one device",
                "show \"Bedroom Fan\"\nshow 345678901 -v",
            )
            .arg(device())
            .arg(verbose()),
        ],
    );
    group(
        "Control",
        vec![
            cmd(
                "on",
                "Turn on a function",
                "on 客厅吸顶灯\non 743765151 fan:3:4",
            ),
            cmd(
                "off",
                "Turn off a function",
                "off \"Bedroom Fan\"\noff 卫生间浴霸 换气",
            ),
        ]
        .into_iter()
        .map(|c| {
            c.arg(device())
                .arg(function())
                .before_help("Relays control the actual load even in wireless mode.")
        })
        .collect(),
    );
    let map = cmd(
        "map",
        "Change the relay type in Home without switching the load",
        "relay map 客厅开关 左键 light\nrelay map 123456 switch",
    )
    .arg(device())
    .arg(function())
    .allow_missing_positional(true)
    .arg(
        Arg::new("TYPE")
            .required(true)
            .value_parser(["switch", "light"])
            .help("Home accessory type"),
    );
    let bind = cmd(
        "bind",
        "Bind or replace a sensor source",
        concat!(
            "sensor bind 主卧空调 --from 主卧温湿度计\n",
            "sensor bind 234567890 air-conditioner:3 --from 345678901 temperature:3:7",
        ),
    )
    .before_help(concat!(
        "Currently each air conditioner can use one ambient temperature source. ",
        "Several air conditioners may share it."
    ))
    .override_usage(format!(
        "{prefix}sensor bind <TARGET> [FUNCTION] --from <SENSOR> [FUNCTION]"
    ))
    .arg(name("TARGET", "Device name or DID receiving the reading").required(true))
    .arg(function())
    .arg(
        name("from", "Sensor name or DID and optional source function")
            .long("from")
            .required(true)
            .num_args(1..=2)
            .value_name("SENSOR"),
    );
    let unbind = cmd(
        "unbind",
        "Remove a sensor binding",
        "sensor unbind 主卧空调",
    )
    .arg(name("TARGET", "Device name or DID receiving the reading").required(true))
    .arg(function());
    group(
        "Configuration",
        vec![
            cmd(
                "relay",
                "Configure relay presentation in Home",
                "relay map 客厅开关 左键 light",
            )
            .subcommand_required(true)
            .subcommand(map),
            cmd(
                "sensor",
                "Configure sensor bindings",
                "sensor bind 主卧空调 --from 主卧温湿度计",
            )
            .subcommand_required(true)
            .subcommands([bind, unbind]),
        ],
    );
    group(
        "Authentication and pairing",
        vec![
            cmd(
                "auth",
                "Manage the Mi Home account",
                "auth login\nauth check",
            )
            .subcommand_required(true)
            .subcommands([
                cmd("login", "Scan a QR code to sign in", "auth login"),
                cmd("check", "Check and maintain credentials", "auth check"),
                cmd("logout", "Sign out and keep Home pairing", "auth logout"),
            ]),
            cmd("pairing", "Check Matter pairing", "pairing\npairing open").subcommand(cmd(
                "open",
                "Open the pairing window if closed",
                "pairing open",
            )),
        ],
    );
    let mut session = match mode {
        Mode::Shell => vec![cmd("run", "Run the bridge in the foreground", "run")],
        Mode::Interactive => vec![
            cmd("history", "Show command history", "history").subcommand(cmd(
                "clear",
                "Confirm and clear shared command history",
                "history clear",
            )),
            cmd("clear", "Clear the screen", "clear"),
            cmd("exit", "Leave this session", "exit"),
        ],
        Mode::Pipe => vec![],
    };
    session.push(
        cmd("help", "Show help for a command path", "help sensor bind")
            .arg(Arg::new("COMMAND").num_args(0..).help("Command path")),
    );
    group("Session", session);
    root.subcommands(commands).help_template(format!("{{about}}\n\n{{usage-heading}} {prefix}[COMMAND]\n{groups}\nOptions:\n{{options}}\n\nExamples:\n  {prefix}status\n  {prefix}help sensor bind\n"))
}
