use super::{Action, Command, Mode, View, command, words};
use crate::management::{Filter, RelayType, Request, Target};
use clap::{ArgMatches, error::ErrorKind};
use std::ffi::OsString;

/// Accept shell arguments without argv[0]. Names are already split by the shell.
pub fn parse_shell(args: impl IntoIterator<Item = impl Into<OsString>>) -> Result<Action, String> {
    parse(args, Mode::Shell)
}

pub fn parse_line(line: &str, mode: Mode) -> Result<Action, String> {
    parse(words::split(line)?, mode)
}

fn parse(
    args: impl IntoIterator<Item = impl Into<OsString>>,
    mode: Mode,
) -> Result<Action, String> {
    parse_args(args, mode).map_err(|message| {
        let mut plain = String::new();
        for c in message.chars() {
            if c.is_control() && c != '\n' {
                plain.extend(c.escape_default());
            } else {
                plain.push(c);
            }
        }
        plain.replace("Usage:  ", "Usage: ")
    })
}

fn parse_args(
    args: impl IntoIterator<Item = impl Into<OsString>>,
    mode: Mode,
) -> Result<Action, String> {
    let argv: Vec<_> = std::iter::once(OsString::from("migate"))
        .chain(args.into_iter().map(Into::into))
        .collect();
    let mut root = command(mode);
    let matches = match root.try_get_matches_from_mut(&argv) {
        Ok(matches) => matches,
        Err(err)
            if matches!(
                err.kind(),
                ErrorKind::DisplayHelp | ErrorKind::DisplayVersion
            ) =>
        {
            return Ok(Action::Print(
                err.to_string().replace("Usage:  ", "Usage: "),
            ));
        }
        Err(err) if err.kind() == ErrorKind::InvalidValue => {
            let mut cmd = &mut root;
            for name in &argv[1..] {
                let Some(name) = name.to_str() else { break };
                if cmd.find_subcommand(name).is_none() {
                    break;
                }
                cmd = cmd.find_subcommand_mut(name).unwrap();
            }
            return Err(format!("{}\n{}\n", err, cmd.render_usage()));
        }
        Err(err) => return Err(err.to_string()),
    };
    let Some((name, args)) = matches.subcommand() else {
        return Ok(if mode == Mode::Shell {
            Action::Session
        } else {
            Action::Empty
        });
    };
    let request = match name {
        "help" => {
            root.build();
            let usage = root.find_subcommand_mut("help").unwrap().render_usage();
            let mut cmd = &mut root;
            for name in args.get_many::<String>("COMMAND").into_iter().flatten() {
                cmd = cmd
                    .find_subcommand_mut(name)
                    .ok_or_else(|| format!("Unknown command '{name}'\n{usage}\n"))?;
            }
            return Ok(Action::Print(
                cmd.render_help().to_string().replace("Usage:  ", "Usage: "),
            ));
        }
        "run" => return Ok(Action::Run),
        "exit" => return Ok(Action::Exit),
        "clear" => return Ok(Action::Clear),
        "history" => {
            return Ok(if args.subcommand().is_some() {
                Action::ClearHistory
            } else {
                Action::History
            });
        }
        "status" => Request::Status,
        "list" => Request::List {
            filter: Filter {
                query: args.get_one::<String>("QUERY").cloned(),
                kind: args.get_one::<String>("type").cloned(),
                issues: args.get_flag("issues"),
            },
        },
        "show" => Request::Show {
            device: args.get_one::<String>("DEVICE").unwrap().clone(),
        },
        "on" | "off" => Request::SetPower {
            target: target(args, "DEVICE"),
            on: name == "on",
        },
        "relay" => {
            let map = args.subcommand_matches("map").unwrap();
            let kind = match map.get_one::<String>("TYPE").unwrap().as_str() {
                "switch" => RelayType::Switch,
                "light" => RelayType::Light,
                _ => unreachable!(),
            };
            Request::MapRelay {
                target: target(map, "DEVICE"),
                kind,
            }
        }
        "sensor" => {
            let (op, args) = args.subcommand().unwrap();
            let target = target(args, "TARGET");
            if op == "bind" {
                // clap allows positionals after options. Here --from separates two selectors.
                if args
                    .index_of("FUNCTION")
                    .or_else(|| args.index_of("TARGET"))
                    > args.index_of("from")
                {
                    let bind = root
                        .find_subcommand_mut("sensor")
                        .unwrap()
                        .find_subcommand_mut("bind")
                        .unwrap();
                    return Err(format!(
                        "Expected the target before --from.\n{}\n",
                        bind.render_usage()
                    ));
                }
                let mut from = args.get_many::<String>("from").unwrap().cloned();
                Request::Bind {
                    target,
                    source: Target {
                        device: from.next().unwrap(),
                        function: from.next(),
                    },
                }
            } else {
                Request::Unbind { target }
            }
        }
        "auth" => match args.subcommand_name().unwrap() {
            "login" => Request::Login,
            "check" => Request::Check,
            "logout" => Request::Logout,
            _ => unreachable!(),
        },
        "pairing" => {
            if args.subcommand().is_some() {
                Request::OpenPairing
            } else {
                Request::Pairing
            }
        }
        _ => unreachable!(),
    };
    let view = match name {
        "status" | "show" if args.get_flag("verbose") => View::Verbose,
        "list" if args.get_flag("expand") => View::Expanded,
        _ => View::Standard,
    };
    Ok(Action::Request(Command { request, view }))
}

fn target(args: &ArgMatches, id: &str) -> Target {
    Target {
        device: args.get_one::<String>(id).unwrap().clone(),
        function: args.get_one::<String>("FUNCTION").cloned(),
    }
}
