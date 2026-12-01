use super::super::rpc::RpcOutcome;
use super::*;

const POWER: PropertyBinding = PropertyBinding { siid: 2, piid: 1 };

#[test]
fn authentication_protocol_and_http_errors_remain_distinct() {
    for (status, body, expected) in [
        (401, "{}", CloudErrorKind::Unauthorized),
        (
            200,
            r#"{"code":-1,"message":"auth err"}"#,
            CloudErrorKind::Unauthorized,
        ),
        (
            200,
            r#"{"code":-1,"message":"SERVICETOKEN_EXPIRED"}"#,
            CloudErrorKind::Unauthorized,
        ),
        (
            426,
            r#"{"code":0,"message":"SERVICETOKEN_EXPIRED"}"#,
            CloudErrorKind::Unauthorized,
        ),
        (
            426,
            r#"{"code":0,"message":"upgrade required"}"#,
            CloudErrorKind::HttpStatus(426),
        ),
        (426, "Upgrade Required", CloudErrorKind::HttpStatus(426)),
        (
            200,
            r#"{"code":3,"message":"other"}"#,
            CloudErrorKind::Unauthorized,
        ),
        (
            200,
            r#"{"code":2,"message":"other"}"#,
            CloudErrorKind::Unauthorized,
        ),
        (
            200,
            r#"{"code":2,"message":"invalid signature"}"#,
            CloudErrorKind::Protocol,
        ),
        (
            200,
            r#"{"code":-6,"message":"service+token/secret"}"#,
            CloudErrorKind::Business(-6),
        ),
        (200, r#"{"code":0,"result":{}}"#, CloudErrorKind::Protocol),
        (429, "{}", CloudErrorKind::HttpStatus(429)),
        (302, "{}", CloudErrorKind::HttpStatus(302)),
    ] {
        let (base, requests) =
            mock_server(vec![MockResponse::json(status, body), response(json!([]))]);
        let client = client(&base, Duration::from_secs(1));
        let error = block_on(client.read_properties(&session(), "device", &[POWER])).unwrap_err();
        assert_eq!(error.kind(), &expected, "{body}");
        assert_eq!(
            error.is_unauthorized(),
            expected == CloudErrorKind::Unauthorized
        );
        assert_eq!(
            error.is_temporary(),
            expected == CloudErrorKind::HttpStatus(429)
        );
        if body.contains("invalid signature") {
            assert!(error.to_string().contains("signature"));
        }
        let diagnostic = format!("{error:?} {error}");
        assert!(!diagnostic.contains("service+token/secret"));
        assert!(!diagnostic.contains("MDEyMzQ1Njc4OWFiY2RlZg=="));
        requests.recv().unwrap();
        assert!(requests.try_recv().is_err());
    }
}

#[test]
fn action_encodes_ordered_native_inputs_and_preserves_correlated_code_and_output() {
    let (base, requests) = mock_server(vec![
        response(
            json!({"did":"device","siid":3,"aiid":4,"code":0,"out":[{"piid":8,"value":"A&B + /中文"}]}),
        ),
        response(json!({"did":"device","siid":3,"aiid":4,"code":-704,"out":[]})),
        response(json!({"did":"wrong","siid":3,"aiid":4,"code":0,"out":[]})),
    ]);
    let client = client(&base, Duration::from_secs(1));
    let session = session();
    let input = vec![
        json!({"piid":2,"value":"A&B + /中文"}),
        json!({"piid":1,"value":42}),
    ];
    let result = block_on(client.action(&session, "device", 3, 4, input.clone())).unwrap();
    assert_eq!(result.code, 0);
    assert_eq!(
        result.result["out"],
        json!([{"piid":8,"value":"A&B + /中文"}])
    );
    let rejection = block_on(client.action(&session, "device", 3, 4, input.clone())).unwrap();
    assert_eq!(rejection.code, -704);
    let error = block_on(client.action(&session, "device", 3, 4, input.clone())).unwrap_err();
    assert_eq!(error.kind(), &CloudErrorKind::Protocol);
    let first = requests.recv().unwrap();
    assert_signed(&first);
    assert_eq!(first.target, "/app/miotspec/action");
    assert_eq!(
        data(&first),
        json!({"params":{"did":"device","siid":3,"aiid":4,"in":input}})
    );
    assert!(first.body.contains("%26"));
    assert!(first.body.contains("%2B"));
    assert!(first.body.contains("%2F"));
    assert!(first.body.contains("%E4%B8%AD"));
    requests.recv().unwrap();
    requests.recv().unwrap();
    assert!(requests.try_recv().is_err());
}

#[test]
fn rpc_encodes_single_request_and_correlates_native_result_and_error() {
    let (base, requests) = dynamic_mock_server(3, |request| {
        let payload = data(request);
        let id = payload["id"].as_u64().unwrap();
        match payload["method"].as_str().unwrap() {
            "get_prop" => MockResponse::json(200, &json!({"code":0,"id":id,"result":["on",23]}).to_string()),
            "set_power" => MockResponse::json(200, &json!({"code":0,"id":id,"error":{"code":-123,"message":"service+token/secret","extra":{"detail":7}}}).to_string()),
            _ => MockResponse::json(200, &json!({"code":0,"id":id+1,"result":["bad"]}).to_string()),
        }
    });
    let client = client(&base, Duration::from_secs(1));
    let session = session();
    assert_eq!(
        block_on(client.rpc(&session, "device/one", "get_prop", json!(["power", "temp"]))).unwrap(),
        RpcOutcome::Result(json!(["on", 23]))
    );
    let rejected =
        block_on(client.rpc(&session, "device/one", "set_power", json!(["off"]))).unwrap();
    assert_eq!(
        rejected,
        RpcOutcome::Error(
            json!({"code":-123,"message":"service+token/secret","extra":{"detail":7}})
        )
    );
    assert!(!format!("{rejected:?}").contains("service+token/secret"));
    let error = block_on(client.rpc(&session, "device/one", "invalid", json!([]))).unwrap_err();
    assert_eq!(error.kind(), &CloudErrorKind::Protocol);
    let first = requests.recv().unwrap();
    assert_signed(&first);
    assert_eq!(first.target, "/app/home/rpc/device%2Fone");
    assert_eq!(data(&first)["method"], "get_prop");
    assert_eq!(data(&first)["params"], json!(["power", "temp"]));
    assert!(data(&first)["id"].as_u64().is_some());
    let second = requests.recv().unwrap();
    assert_ne!(data(&first)["id"], data(&second)["id"]);
    requests.recv().unwrap();
    assert!(requests.try_recv().is_err());
}

#[test]
fn action_and_rpc_failures_are_never_replayed() {
    for (status, body, expected) in [
        (
            200,
            r#"{"code":3,"message":"SERVICETOKEN_EXPIRED"}"#,
            CloudErrorKind::Unauthorized,
        ),
        (503, "unavailable", CloudErrorKind::HttpStatus(503)),
    ] {
        for action in [true, false] {
            let (base, requests) = mock_server(vec![
                MockResponse::json(status, body),
                response(json!({"code":0})),
            ]);
            let client = client(&base, Duration::from_secs(1));
            let error = if action {
                block_on(client.action(&session(), "device", 1, 1, vec![])).unwrap_err()
            } else {
                block_on(client.rpc(&session(), "device", "set_power", json!(["on"]))).unwrap_err()
            };
            assert_eq!(error.kind(), &expected);
            let request = requests.recv().unwrap();
            assert_signed(&request);
            assert!(requests.try_recv().is_err());
        }
    }
}

#[test]
fn redirect_with_location_is_not_followed() {
    let redirect = MockResponse::raw(
        "HTTP/1.1 302 Found\r\nLocation: /followed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
    );
    let (base, requests) = mock_server(vec![redirect, response(json!([]))]);
    let client = client(&base, Duration::from_secs(1));
    let error = block_on(client.read_properties(&session(), "device", &[POWER])).unwrap_err();
    assert_eq!(error.kind(), &CloudErrorKind::HttpStatus(302));
    requests.recv().unwrap();
    assert!(requests.try_recv().is_err());
}
