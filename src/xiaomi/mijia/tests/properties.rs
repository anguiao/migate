use super::support::*;
use super::*;
use crate::xiaomi::{
    capability::PropertyBinding,
    property::{PropertyReading, PropertyResults},
    tests::support::{MockResponse, mock_server},
};
use futures_lite::future;
use serde_json::{Value, json};
use std::time::Duration;

const POWER: PropertyBinding = PropertyBinding { siid: 2, piid: 1 };

#[test]
fn batch_reads_and_writes_correlate_partial_results_in_request_order() {
    let level = PropertyBinding { siid: 2, piid: 2 };
    let mode = PropertyBinding { siid: 4, piid: 1 };
    let (base, requests) = mock_server(vec![
        super::response(json!([
            {"did":"target","siid":4,"piid":1,"code":-704042011},
            {"did":"target","siid":2,"piid":2,"code":0,"value":35.5},
            {"did":"target","siid":2,"piid":1,"code":0,"value":true,"updateTime":1700000000}
        ])),
        super::response(json!([
            {"did":"target","siid":4,"piid":1,"code":-704},
            {"did":"target","siid":2,"piid":1,"code":1},
            {"did":"target","siid":2,"piid":2,"code":0}
        ])),
    ]);
    let cloud = client(&base, Duration::from_secs(1));
    let session = session();
    let reads =
        future::block_on(cloud.read_properties(&session, "target", &[POWER, level, mode])).unwrap();
    assert!(!reads.protocol_error);
    assert_eq!(reads.items.len(), 3);
    assert_eq!(
        reads.items[0],
        Ok(PropertyReading {
            value: json!(true),
            update_time: Some(1_700_000_000)
        })
    );
    assert_eq!(
        reads.items[1],
        Ok(PropertyReading {
            value: json!(35.5),
            update_time: None
        })
    );
    assert_eq!(
        reads.items[2].as_ref().unwrap_err().kind(),
        &CloudErrorKind::PropertyRejected(-704042011)
    );
    let writes = future::block_on(cloud.set_properties(
        &session,
        "target",
        &[(POWER, json!(false)), (level, json!(50)), (mode, json!(1))],
    ))
    .unwrap();
    assert!(!writes.protocol_error);
    assert_eq!(writes.items.len(), 3);
    assert_eq!(writes.items[..2], [Ok(()), Ok(())]);
    assert_eq!(
        writes.items[2].as_ref().unwrap_err().kind(),
        &CloudErrorKind::PropertyRejected(-704)
    );
    for (path, body) in [
        (
            "/app/miotspec/prop/get",
            json!({"datasource":2,"params":[{"did":"target","siid":2,"piid":1},{"did":"target","siid":2,"piid":2},{"did":"target","siid":4,"piid":1}]}),
        ),
        (
            "/app/miotspec/prop/set",
            json!({"params":[{"did":"target","siid":2,"piid":1,"value":false},{"did":"target","siid":2,"piid":2,"value":50},{"did":"target","siid":4,"piid":1,"value":1}]}),
        ),
    ] {
        let request = requests.recv().unwrap();
        assert_eq!(request.target, path);
        assert_eq!(form_data(&request.body), body);
        assert_signed(&request);
        let headers = request.headers.to_ascii_lowercase();
        assert!(headers.starts_with("post "));
        assert!(headers.contains("servicetoken=service+token/secret"));
        assert!(headers.contains("content-type: application/x-www-form-urlencoded"));
    }
    assert!(requests.try_recv().is_err());
}

#[test]
fn batch_property_identity_errors_keep_confirmed_items() {
    let brightness = PropertyBinding { siid: 2, piid: 2 };
    for invalid in [
        json!([]),
        json!([{"did":"target","siid":2,"piid":2,"code":0},{"did":"target","siid":2,"piid":2,"code":0}]),
        json!([{"did":"foreign","siid":2,"piid":2,"code":0}]),
        json!([{"did":"target","siid":2,"code":0}]),
        json!([{"did":"target","siid":9,"piid":9,"code":0}]),
    ] {
        let mut items = vec![json!({"did":"target","siid":2,"piid":1,"code":0})];
        items.extend(invalid.as_array().unwrap().iter().cloned());
        let body = json!({"code":0,"result":items}).to_string();
        let (base, _) = mock_server(vec![MockResponse::json(200, &body)]);
        let cloud = crate::xiaomi::mijia::MijiaClient::for_test(&base, Duration::from_secs(1));
        let result = future::block_on(cloud.set_properties(
            &token_session("token"),
            "target",
            &[(POWER, json!(true)), (brightness, json!(50))],
        ))
        .unwrap();
        assert!(result.protocol_error, "{body}");
        assert_eq!(result.items[0], Ok(()), "{body}");
        assert_eq!(
            result.items[1].as_ref().unwrap_err().kind(),
            &CloudErrorKind::Protocol,
            "{body}"
        );
    }
}

#[test]
fn invalid_property_inputs_are_rejected_before_sending_http() {
    let (base, requests) = mock_server(vec![MockResponse::json(200, "{}")]);
    let cloud = crate::xiaomi::mijia::MijiaClient::for_test(&base, Duration::from_secs(1));
    for items in [
        vec![],
        vec![(POWER, json!(true)), (POWER, json!(false))],
        vec![(POWER, Value::Null)],
        vec![(POWER, json!("1"))],
        vec![(POWER, json!([]))],
        vec![(POWER, json!({}))],
    ] {
        let error =
            future::block_on(cloud.set_properties(&token_session("token"), "target", &items))
                .unwrap_err();
        assert_eq!(error.kind(), &CloudErrorKind::InvalidInput);
    }
    for bindings in [vec![], vec![POWER, POWER]] {
        let error =
            future::block_on(cloud.read_properties(&token_session("token"), "target", &bindings))
                .unwrap_err();
        assert_eq!(error.kind(), &CloudErrorKind::InvalidInput);
    }
    for (did, binding) in [
        ("", POWER),
        ("bad\n", POWER),
        ("target", PropertyBinding { siid: 0, piid: 1 }),
        ("target", PropertyBinding { siid: 2, piid: 0 }),
    ] {
        for error in [
            future::block_on(cloud.read_property_value(&token_session("token"), did, binding))
                .unwrap_err(),
            future::block_on(cloud.set_property(&token_session("token"), did, binding, true))
                .unwrap_err(),
        ] {
            assert_eq!(error.kind(), &CloudErrorKind::InvalidInput);
        }
    }
    assert!(requests.try_recv().is_err());
}

#[test]
fn realtime_read_failures_are_returned_without_a_cached_retry() {
    for (status, body, expected) in [
        (503, "{}", CloudErrorKind::HttpStatus(503)),
        (
            200,
            r#"{"code":0,"result":[{"did":"target","siid":2,"piid":1,"code":-704030023}]}"#,
            CloudErrorKind::PropertyRejected(-704_030_023),
        ),
    ] {
        let (base, requests) = mock_server(vec![
            MockResponse::json(status, body),
            MockResponse::json(
                200,
                r#"{"code":0,"result":[{"did":"target","siid":2,"piid":1,"code":0,"value":true}]}"#,
            ),
        ]);
        let cloud = crate::xiaomi::mijia::MijiaClient::for_test(&base, Duration::from_secs(1));
        let error = future::block_on(cloud.read_property_observation(
            &token_session("token"),
            "target",
            POWER,
        ))
        .unwrap_err();
        assert_eq!(error.kind(), &expected);
        let request = requests.recv().unwrap();
        assert_eq!(
            form_data(&request.body),
            json!({"datasource":2,"params":[{"did":"target","siid":2,"piid":1}]})
        );
        assert!(requests.recv_timeout(Duration::from_millis(20)).is_err());
    }
}

#[test]
fn property_reads_accept_scalar_values_with_successful_item_codes() {
    for value in [
        json!(true),
        json!(false),
        json!(0),
        json!(1),
        json!(2.5),
        json!("P0_M0_T26_S0_D1"),
    ] {
        let body =
            json!({"code":0,"result":[{"did":"target","siid":2,"piid":1,"code":0,"value":value}]})
                .to_string();
        let (base, _) = mock_server(vec![MockResponse::json(200, &body)]);
        let cloud = crate::xiaomi::mijia::MijiaClient::for_test(&base, Duration::from_secs(1));
        assert_eq!(
            future::block_on(cloud.read_property_value(&token_session("token"), "target", POWER))
                .unwrap(),
            value
        );
    }
    for value in [Value::Null, json!([]), json!({})] {
        let body =
            json!({"code":0,"result":[{"did":"target","siid":2,"piid":1,"code":0,"value":value}]})
                .to_string();
        let (base, _) = mock_server(vec![MockResponse::json(200, &body)]);
        let cloud = crate::xiaomi::mijia::MijiaClient::for_test(&base, Duration::from_secs(1));
        assert_eq!(
            future::block_on(cloud.read_property_value(&token_session("token"), "target", POWER))
                .unwrap_err()
                .kind(),
            &CloudErrorKind::Protocol
        );
    }
    let (base, _) = mock_server(vec![MockResponse::json(
        200,
        r#"{"code":0,"result":[{"did":"target","siid":2,"piid":1,"code":0}]}"#,
    )]);
    let cloud = crate::xiaomi::mijia::MijiaClient::for_test(&base, Duration::from_secs(1));
    assert_eq!(
        future::block_on(cloud.read_property_value(&token_session("token"), "target", POWER))
            .unwrap_err()
            .kind(),
        &CloudErrorKind::Protocol
    );
    let (base, _) = mock_server(vec![MockResponse::json(
        200,
        r#"{"code":0,"result":[{"did":"target","siid":2,"piid":1,"code":1,"value":true}]}"#,
    )]);
    let cloud = crate::xiaomi::mijia::MijiaClient::for_test(&base, Duration::from_secs(1));
    assert_eq!(
        future::block_on(cloud.read_property_value(&token_session("token"), "target", POWER))
            .unwrap_err()
            .kind(),
        &CloudErrorKind::PropertyRejected(1)
    );
}

#[test]
fn property_operations_reject_invalid_envelopes_and_unassociated_results() {
    let item = json!({"did":"target","siid":2,"piid":1,"code":0,"value":true});
    let mut invalid_items = vec![
        json!([]),
        json!([item.clone(), item.clone()]),
        json!([item.clone(), {"did":"other","siid":2,"piid":1,"code":0,"value":true}]),
    ];
    for (field, value) in [
        ("did", json!("other")),
        ("did", json!(123)),
        ("siid", json!(3)),
        ("piid", json!(2)),
        ("siid", json!("2")),
        ("piid", json!(1.0)),
        ("code", json!(true)),
        ("code", json!("0")),
    ] {
        let mut invalid = item.clone();
        invalid[field] = value;
        invalid_items.push(json!([invalid]));
    }
    for field in ["did", "siid", "piid", "code"] {
        let mut invalid = item.clone();
        invalid.as_object_mut().unwrap().remove(field);
        invalid_items.push(json!([invalid]));
    }
    let mut bodies = vec![
        json!({}),
        json!({"code":0}),
        json!({"code":0,"result":null}),
        json!({"code":0,"result":{}}),
        json!({"code":"0","result":[item.clone()]}),
    ];
    bodies.extend(
        invalid_items
            .into_iter()
            .map(|result| json!({"code":0,"result":result})),
    );
    for body in bodies {
        let (base, requests) = mock_server(vec![
            MockResponse::json(200, &body.to_string()),
            MockResponse::json(200, &body.to_string()),
        ]);
        let cloud = crate::xiaomi::mijia::MijiaClient::for_test(&base, Duration::from_secs(1));
        let errors = [
            future::block_on(cloud.read_property_value(&token_session("token"), "target", POWER))
                .unwrap_err(),
            future::block_on(cloud.set_property(&token_session("token"), "target", POWER, true))
                .unwrap_err(),
        ];
        for error in errors {
            assert_eq!(error.kind(), &CloudErrorKind::Protocol, "{body}");
            assert!(!error.is_temporary());
            assert!(!error.is_device_offline());
            assert!(!error.is_device_forbidden());
        }
        assert_eq!(requests.try_iter().count(), 2);
    }
}

#[test]
fn property_failures_preserve_official_business_codes_and_failure_scope() {
    for (code, unauthorized, offline, forbidden) in [
        (-704_042_011, false, true, false),
        (-704_010_000, false, false, true),
        (-704_012_904, false, false, true),
        (-704_012_905, false, false, true),
        (-704_012_901, true, false, false),
        (-704_012_902, true, false, false),
        (-704_012_903, true, false, false),
        (-704_030_023, false, false, false),
        (-704_220_043, false, false, false),
        (-704_083_036, false, false, false),
        (17, false, false, false),
    ] {
        let body = json!({"code":0,"result":[{"did":"target","siid":2,"piid":1,"code":code,"message":"response-secret"}]}).to_string();
        let (base, requests) = mock_server(vec![
            MockResponse::json(200, &body),
            MockResponse::json(200, &body),
        ]);
        let cloud = crate::xiaomi::mijia::MijiaClient::for_test(&base, Duration::from_secs(1));
        for error in [
            future::block_on(cloud.read_property_value(
                &token_session("access-secret"),
                "target",
                POWER,
            ))
            .unwrap_err(),
            future::block_on(cloud.set_property(
                &token_session("access-secret"),
                "target",
                POWER,
                true,
            ))
            .unwrap_err(),
        ] {
            assert_eq!(error.kind(), &CloudErrorKind::PropertyRejected(code));
            assert_eq!(error.is_unauthorized(), unauthorized);
            assert_eq!(error.is_device_offline(), offline);
            assert_eq!(error.is_device_forbidden(), forbidden);
            assert!(!error.is_temporary());
            assert!(!format!("{error:?} {error}").contains("secret"));
        }
        assert_eq!(requests.try_iter().count(), 2);
    }
}

#[test]
fn property_http_failures_are_classified_without_automatic_retries() {
    for (status, temporary, unauthorized) in [
        (401, false, true),
        (403, false, false),
        (408, true, false),
        (429, true, false),
        (500, true, false),
        (503, true, false),
        (400, false, false),
    ] {
        let (base, requests) = mock_server(vec![
            MockResponse::json(status, "response-secret"),
            MockResponse::json(200, r#"{"code":0,"result":[]}"#),
        ]);
        let cloud = crate::xiaomi::mijia::MijiaClient::for_test(&base, Duration::from_secs(1));
        let error = future::block_on(cloud.set_property(
            &token_session("access-secret"),
            "target",
            POWER,
            true,
        ))
        .unwrap_err();
        assert_eq!(
            error.kind(),
            &if unauthorized {
                CloudErrorKind::Unauthorized
            } else {
                CloudErrorKind::HttpStatus(status)
            }
        );
        assert_eq!(error.is_temporary(), temporary);
        assert_eq!(error.is_unauthorized(), unauthorized);
        assert!(!error.is_device_offline());
        assert!(!error.is_device_forbidden());
        assert!(!format!("{error:?} {error}").contains("secret"));
        requests.recv().unwrap();
        assert!(requests.try_recv().is_err());
    }
}

#[test]
fn property_outer_rejections_remain_distinct_from_correlated_device_rejections() {
    for code in [-704_012_901, -704_042_011, -704_010_000, -704_012_904, 1] {
        let (base, _) = mock_server(vec![MockResponse::json(
            200,
            &json!({"code":code,"message":"secret"}).to_string(),
        )]);
        let cloud = crate::xiaomi::mijia::MijiaClient::for_test(&base, Duration::from_secs(1));
        let error =
            future::block_on(cloud.set_property(&token_session("token"), "target", POWER, true))
                .unwrap_err();
        assert_eq!(error.kind(), &CloudErrorKind::Business(code));
        assert_eq!(error.is_unauthorized(), code == -704_012_901);
        assert!(!error.is_device_offline());
        assert!(!error.is_device_forbidden());
    }
}

#[test]
fn property_reads_and_writes_time_out_during_headers_or_body_without_replay() {
    for write in [false, true] {
        for partial_body in [false, true] {
            let (_release, gate) = flume::bounded(0);
            let (sent, body_started) = flume::bounded(1);
            let (base, requests) = dynamic_mock_server(2, move |_| {
                let response = MockResponse::json(200, r#"{"code":0,"result":[]}"#);
                if partial_body {
                    response.hold_body_after(5, sent.clone(), gate.clone())
                } else {
                    response.gated(gate.clone())
                }
            });
            let cloud = client(&base, Duration::from_millis(400));
            let session = token_session("token");
            let error = if write {
                future::block_on(cloud.set_property(&session, "target", POWER, true)).unwrap_err()
            } else {
                future::block_on(cloud.read_property_value(&session, "target", POWER)).unwrap_err()
            };
            assert_eq!(error.kind(), &CloudErrorKind::Timeout);
            assert!(error.is_temporary());
            assert_eq!(body_started.try_recv().is_ok(), partial_body);
            assert_eq!(requests.try_iter().count(), 1);
        }
    }
}

impl MijiaClient {
    async fn read_property_value(
        &self,
        credential: &MijiaSession,
        did: &str,
        binding: PropertyBinding,
    ) -> Result<Value, CloudError> {
        Ok(self
            .read_property_observation(credential, did, binding)
            .await?
            .value)
    }

    pub(in crate::xiaomi) async fn read_property_observation(
        &self,
        credential: &MijiaSession,
        did: &str,
        binding: PropertyBinding,
    ) -> Result<PropertyReading, CloudError> {
        single_result(
            "read Xiaomi property",
            self.read_properties(credential, did, &[binding]).await?,
        )
    }

    async fn set_property(
        &self,
        credential: &MijiaSession,
        did: &str,
        binding: PropertyBinding,
        value: bool,
    ) -> Result<(), CloudError> {
        single_result(
            "write Xiaomi property",
            self.set_properties(credential, did, &[(binding, json!(value))])
                .await?,
        )
    }
}

fn single_result<T>(
    operation: &'static str,
    result: PropertyResults<T, CloudError>,
) -> Result<T, CloudError> {
    if result.protocol_error {
        return Err(CloudError::protocol(operation));
    }
    result
        .items
        .into_iter()
        .next()
        .expect("one property was requested")
}
