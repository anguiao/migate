use super::*;
use crate::{
    storage::tests::XiaomiTestFixture,
    storage::{Store, TokenSet, XiaomiRecord},
    xiaomi::{
        certificate::{CertificateValidity, ClientIdentity},
        cloud::CloudClient,
        tests::support::{MockResponse, dynamic_mock_server, mock_server, sign_csr},
    },
};
use base64::{Engine, engine::general_purpose::STANDARD};
use futures_lite::future::{self, block_on};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicI64, Ordering},
    },
    time::Duration,
};

use login_peer::{Failure, make_peers, previous_record};
pub(crate) use login_peer::{controlled_login, wait_for_test_signal};
use support::*;

mod bridge;
mod certificate;
mod check;
mod lifecycle;
mod login;
pub(crate) mod login_peer;
mod maintenance;
mod recovery;
mod support;
