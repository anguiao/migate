use super::*;
use crate::{
    storage::{AccountRecovery, RecoveryStop},
    xiaomi::tests::support::ReceivedRequest,
};
use std::sync::{atomic::AtomicUsize, mpsc::Receiver};
use url::Url;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Failure {
    None,
    LongQr,
    QrVerification,
    Expired,
    WrongQrUid,
    Sts,
    Mijia,
    MijiaUid,
    Consent,
    ContextUid,
    Verification,
    Token,
    TokenPending,
    TokenAndCertificatePending,
    HomeUid,
    HomeMixedUid,
    HomeMissing,
    Certificate,
    CertificatePending,
}

pub(crate) struct Peers {
    _poll_release: flume::Sender<()>,
    pub(crate) auth: AuthService,
    pub(super) account: Receiver<ReceivedRequest>,
    pub(super) mijia: Receiver<ReceivedRequest>,
    pub(super) ha: Receiver<ReceivedRequest>,
    requests: Arc<AtomicUsize>,
    pub(crate) token_started: Arc<AtomicBool>,
    pub(crate) token_finished: flume::Receiver<()>,
    pub(crate) token_release: flume::Sender<()>,
    pub(crate) certificate_started: Arc<AtomicBool>,
    pub(crate) certificate_finished: Arc<AtomicBool>,
    pub(crate) certificate_release: flume::Sender<()>,
}

impl Peers {
    pub(crate) fn request_count(&self) -> usize {
        self.requests.load(Ordering::SeqCst)
    }
}

fn response(status: u16, headers: &str, body: &str) -> MockResponse {
    MockResponse::raw(format!(
        "HTTP/1.1 {status} Test\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    ))
}
fn redirect(location: &str) -> MockResponse {
    response(302, &format!("Location: {location}\r\n"), "")
}
fn qr_body(timeout: u64) -> String {
    json!({"loginUrl":"https://c3.account.xiaomi.com/longPolling/scan?ticket=qr-secret", "lp":"https://c3.lp.account.xiaomi.com/longPolling/login?ticket=poll-secret", "qr":"https://c3.account.xiaomi.com/longPolling/qr?ticket=qr-secret", "timeout":timeout}).to_string()
}
pub(crate) fn controlled_login(store: &Store, uid: &'static str) -> Peers {
    make_peers_for(store, Failure::TokenAndCertificatePending, uid)
}

pub(crate) fn make_peers(store: &Store, failure: Failure) -> Peers {
    make_peers_for(store, failure, "uid")
}

fn make_peers_for(store: &Store, failure: Failure, uid: &'static str) -> Peers {
    let requests = Arc::new(AtomicUsize::new(0));
    let account_requests = requests.clone();
    let (poll_release, held_poll) = flume::bounded(0);
    let mut step = 0usize;
    let mut redirect_uri = String::new();
    let mut state = String::new();
    let mut followup = String::new();
    let (account_base, account) = dynamic_mock_server(30, move |request| {
        account_requests.fetch_add(1, Ordering::SeqCst);
        if failure == Failure::Expired && request.target.starts_with("/longPolling/login?") {
            return MockResponse::json(200, "{}").gated(held_poll.clone());
        }
        let current = step % 10;
        step += 1;
        match current {
            0 if failure == Failure::QrVerification => redirect("https://account.xiaomi.com/pass/notification?ticket=verify-secret"),
            0 => {
                let body = match failure {
                    Failure::LongQr => qr_body(60).replace("qr-secret", &"x".repeat(5000)),
                    // Allow the one-second request timeout to trigger another poll.
                    Failure::Expired => qr_body(2),
                    _ => qr_body(60),
                };
                response(200, "Set-Cookie: qrSession=qr-cookie; Domain=account.xiaomi.com; Path=/\r\n", &body)
            }
            1 => MockResponse::json(200, &format!("&&&START&&&{}", json!({"code":0,"userId":if failure == Failure::WrongQrUid {"other"} else {uid},"cUserId":"cuser-new","passToken":"pass-new","ssecurity":"c2VjdXJpdHk=","location":"https://sts.api.io.mi.com/sts?ticket=sts-secret"}))),
            2 if failure == Failure::Sts => MockResponse::json(503, "unavailable"),
            2 => response(200, "Set-Cookie: serviceToken=service-new; Path=/\r\n", ""),
            3 => {
                let url = Url::parse(&format!("https://account.xiaomi.com{}", request.target)).unwrap();
                let query: std::collections::HashMap<_, _> = url.query_pairs().into_owned().collect();
                redirect_uri = query["redirect_uri"].clone();
                state = query["state"].clone();
                followup = url.to_string();
                redirect("/pass/serviceLogin?sid=oauth")
            }
            4 => redirect("/sts/oauth?ticket=oauth-ticket"),
            5 => redirect("/fe/service/oauth2/authorize"),
            6 => response(200, "Content-Type: text/html\r\n", "consent SPA"),
            7 if failure == Failure::Consent => MockResponse::json(200, r#"{"code":96012}"#),
            7 if failure == Failure::Verification => MockResponse::json(200, r#"{"notificationUrl":"https://account.xiaomi.com/pass/notification?ticket=verify-secret"}"#),
            7 => MockResponse::json(200, &json!({"code":0,"data":{"user":{"userId":if failure == Failure::ContextUid {"other"} else {uid}},"client_id":crate::xiaomi::cloud::CLIENT_ID.to_string(),"redirect_uri":redirect_uri,"pt":"pt-secret","device_id":"0123456789abcdef0123456789abcdef","followup":followup,"scope_id":"1 2","_ssign":"ssign-secret"}}).to_string()),
            8 => MockResponse::json(200, r#"{"code":0,"data":{"followup":"https://account.xiaomi.com/sts/oauth?ticket=grant-secret"}}"#),
            9 => redirect(&format!("{redirect_uri}?code=code-secret&state={state}")),
            _ => unreachable!(),
        }
    });
    let mijia_requests = requests.clone();
    let (mijia_base, mijia) = dynamic_mock_server(20, move |_| {
        mijia_requests.fetch_add(1, Ordering::SeqCst);
        if failure == Failure::Mijia {
            return MockResponse::json(503, "unavailable");
        }
        let uid = if failure == Failure::MijiaUid {
            "other"
        } else {
            uid
        };
        MockResponse::json(200, &json!({"code":0,"result":{"homelist":[{"uid":uid,"id":"1","dids":[],"roomlist":[]}],"has_more":false}}).to_string())
    });
    let mut tokens = 0;
    let mut certificates = 0;
    let token_started = Arc::new(AtomicBool::new(false));
    let token_signal = token_started.clone();
    let (token_done, token_finished) = flume::bounded(1);
    let (token_release, token_gate) = flume::bounded(1);
    let certificate_started = Arc::new(AtomicBool::new(false));
    let certificate_signal = certificate_started.clone();
    let certificate_finished = Arc::new(AtomicBool::new(false));
    let certificate_completion = certificate_finished.clone();
    let (certificate_release, certificate_gate) = flume::bounded(1);
    let ha_requests = requests.clone();
    let (ha_base, ha) = dynamic_mock_server(30, move |request| {
        ha_requests.fetch_add(1, Ordering::SeqCst);
        if request.target.contains("get_token") {
            tokens += 1;
            token_signal.store(true, Ordering::SeqCst);
            if failure == Failure::Token {
                MockResponse::json(503, "unavailable")
            } else if failure == Failure::TokenPending
                || (failure == Failure::TokenAndCertificatePending && tokens == 1)
            {
                let done = token_done.clone();
                MockResponse::json(200, &token_body("access-new", "refresh-new"))
                    .gated(token_gate.clone())
                    .on_sent(move || {
                        let _ = done.try_send(());
                    })
            } else {
                MockResponse::json(200, &token_body("access-new", "refresh-new"))
            }
        } else if request.target.ends_with("gethome") {
            match failure {
                Failure::HomeUid => MockResponse::json(200, &home_body(Some("other"), &[])),
                Failure::HomeMixedUid => MockResponse::json(
                    200,
                    r#"{"code":0,"result":{"homelist":[{"uid":"uid","dids":[]},{"uid":"other","dids":[]}]}}"#,
                ),
                Failure::HomeMissing => MockResponse::json(200, &home_body(None, &[])),
                _ => MockResponse::json(200, &home_body(Some(uid), &[])),
            }
        } else if request.target.contains("get_central_crt") {
            certificates += 1;
            if failure == Failure::Certificate && certificates == 1 {
                MockResponse::json(503, "unavailable")
            } else if matches!(
                failure,
                Failure::CertificatePending | Failure::TokenAndCertificatePending
            ) && certificates == 1
            {
                certificate_signal.store(true, Ordering::SeqCst);
                let finished = certificate_completion.clone();
                certificate_response(request)
                    .gated(certificate_gate.clone())
                    .on_sent(move || finished.store(true, Ordering::SeqCst))
            } else {
                certificate_response(request)
            }
        } else {
            panic!("unexpected HA request {}", request.target)
        }
    });
    Peers {
        _poll_release: poll_release,
        auth: AuthService {
            store: store.xiaomi(),
            cloud: CloudClient::for_test(&ha_base, Duration::from_secs(1)).unwrap(),
            account: AccountClient::for_test(&account_base, Duration::from_secs(1)),
            mijia: crate::xiaomi::mijia::MijiaClient::for_test(&mijia_base, Duration::from_secs(1)),
            now,
        },
        account,
        mijia,
        ha,
        requests,
        token_started,
        token_finished,
        token_release,
        certificate_started,
        certificate_finished,
        certificate_release,
    }
}
pub(crate) fn previous_record() -> XiaomiRecord {
    let mut previous = valid_record("uid", "access-old", NOW + 500, NOW + 1_000_000);
    previous.recovery = AccountRecovery {
        credentials: AccountCredentials::new(
            "uid".into(),
            "cuser-old".into(),
            "pass-old".into(),
            AccountClientIdentity::new("device-old".into(), "agent-old".into()).unwrap(),
        )
        .unwrap(),
        stop: Some(RecoveryStop::Rejected),
    };
    previous.ha.stopped = true;
    previous
}

pub(crate) async fn wait_for_test_signal(signal: Arc<AtomicBool>) {
    future::or(wait_for_signal(signal), async {
        async_io::Timer::after(Duration::from_secs(2)).await;
        panic!("timed out waiting for the test peer");
    })
    .await;
}
