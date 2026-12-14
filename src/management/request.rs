use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Target {
    pub device: String,
    pub function: Option<String>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Filter {
    pub query: Option<String>,
    pub kind: Option<String>,
    pub issues: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelayType {
    Switch,
    Light,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    Status {
        verbose: bool,
    },
    List {
        filter: Filter,
        expand: bool,
    },
    Show {
        device: String,
        verbose: bool,
    },
    SetPower {
        target: Target,
        on: bool,
    },
    MapRelay {
        target: Target,
        kind: RelayType,
    },
    Bind {
        target: Target,
        source: Target,
    },
    Unbind {
        target: Target,
    },
    Candidates {
        operation_filter: Option<crate::app::catalog::Operation>,
        device: Option<String>,
        target: Option<Target>,
    },
    Login,
    Check,
    Logout,
    Pairing,
    OpenPairing,
}
