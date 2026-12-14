//! Shared property transport and receipt settlement for device commands.
use super::super::{
    model::{AdapterError, PathKind, StepReceipt},
    routing::ControlPath,
    state::{Context, LogicalSink},
    work::DeviceWork,
};
use super::{CommandOperation, DeviceWriteGate};
use crate::{
    device::CommandError,
    xiaomi::{
        capability::PropertyBinding,
        central::{CentralError, RequestStage, SendDecision, SendHooks},
        cloud::{CloudError, CloudErrorKind},
        lan::{Client, Failure, RequestError, SendStage},
        property::PropertyResults,
    },
};
use serde_json::Value;
use std::{cell::RefCell, fmt::Display, rc::Rc};

type AfterWrite =
    fn(&Context, &DeviceWork, &str, &[(PropertyBinding, Value)], &DeviceWriteGate, u64);

pub(super) fn cloud_command_error(error: &CloudError) -> CommandError {
    match error.kind() {
        CloudErrorKind::Timeout => CommandError::Timeout,
        CloudErrorKind::Business(code)
        | CloudErrorKind::PropertyRejected(code)
        | CloudErrorKind::ActionRejected(code) => {
            CommandError::Rejected(format!("cloud code {code}"))
        }
        CloudErrorKind::Unauthorized => CommandError::Rejected(error.to_string()),
        _ => CommandError::Uncertain(error.to_string()),
    }
}

fn local_command_error(error: &CentralError) -> CommandError {
    match error {
        CentralError::Timeout => CommandError::Timeout,
        CentralError::Rejected(code) => CommandError::Rejected(format!("gateway code {code}")),
        _ => CommandError::Uncertain(error.to_string()),
    }
}

fn direct_command_error(error: &RequestError) -> CommandError {
    match error.failure {
        Failure::Timeout => CommandError::Timeout,
        Failure::Rejected(code) => CommandError::Rejected(format!("device code {code}")),
        _ => CommandError::Uncertain(error.to_string()),
    }
}

pub(super) fn failed_receipt(error: &CommandError, cause: impl Display) -> StepReceipt {
    match error {
        CommandError::Rejected(_) => StepReceipt::Rejected(cause.to_string()),
        _ => StepReceipt::Uncertain(cause.to_string()),
    }
}

/// Keep each correlated receipt even when an extra response invalidates the batch.
fn record_results<E: Display>(
    operation: &CommandOperation,
    results: &PropertyResults<(), E>,
    classify: fn(&E) -> CommandError,
    invalid: impl Display,
) -> Result<(), CommandError> {
    let mut result = Ok(());
    let mut receipts = Vec::with_capacity(results.items.len());
    for item in &results.items {
        receipts.push(match item {
            Ok(()) => StepReceipt::Accepted,
            Err(cause) => {
                let error = classify(cause);
                let receipt = failed_receipt(&error, cause);
                if result.is_ok() || matches!(receipt, StepReceipt::Uncertain(_)) {
                    result = Err(error);
                }
                receipt
            }
        });
    }
    operation.receipts(receipts);
    if result.is_ok() && results.protocol_error {
        return Err(CommandError::SendFailed(invalid.to_string()));
    }
    result
}

pub(super) fn alive(work: &DeviceWork, sink: &LogicalSink) -> bool {
    !work.life.is_closed() && !sink.life.is_closed()
}

/// One settled property batch: logical result plus a transport maintenance report.
pub(super) struct BatchReceipt {
    pub(super) result: Result<(), CommandError>,
    /// A fallible transport maintenance report after the receipt already settled.
    pub(super) maintenance: Option<AdapterError>,
}

pub(super) enum BatchAttempt {
    /// No byte was written; the caller re-encodes and retries.
    Withdrawn,
    Settled(BatchReceipt),
}

pub(super) fn settle_direct_failure(
    context: &Rc<Context>,
    did: &str,
    client: &Client,
    error: &RequestError,
    operation: &CommandOperation,
    count: usize,
) -> BatchAttempt {
    let maintenance = context.lan_business_failure(did, client, error).err();
    if error.stage == SendStage::BeforeSend && maintenance.is_none() {
        BatchAttempt::Withdrawn
    } else {
        let result = if error.stage == SendStage::Sent {
            let result = direct_command_error(error);
            operation.receipts(vec![failed_receipt(&result, error); count]);
            result
        } else {
            CommandError::SendFailed(error.to_string())
        };
        BatchAttempt::Settled(BatchReceipt {
            result: Err(result),
            maintenance,
        })
    }
}

/// Apply the caller's observation decision after shared receipt settlement.
/// Local completion keeps this inside the response callback so later frames
/// cannot overtake the accepted write's observation.
pub(super) type ReceiptHandler = dyn Fn(Result<(), CommandError>, bool) -> Result<(), CommandError>;

fn complete_receipt(
    mut receipt: BatchReceipt,
    on_receipt: Option<&Rc<ReceiptHandler>>,
    observation_current: bool,
) -> BatchReceipt {
    if let Some(on_receipt) = on_receipt {
        receipt.result = on_receipt(receipt.result, observation_current);
    }
    receipt
}

fn complete_attempt(
    attempt: BatchAttempt,
    on_receipt: Option<&Rc<ReceiptHandler>>,
    observation_current: bool,
) -> BatchAttempt {
    match attempt {
        BatchAttempt::Withdrawn => BatchAttempt::Withdrawn,
        BatchAttempt::Settled(receipt) => {
            BatchAttempt::Settled(complete_receipt(receipt, on_receipt, observation_current))
        }
    }
}

fn settled(
    result: Result<(), CommandError>,
    on_receipt: Option<&Rc<ReceiptHandler>>,
) -> BatchAttempt {
    BatchAttempt::Settled(complete_receipt(
        BatchReceipt {
            result,
            maintenance: None,
        },
        on_receipt,
        true,
    ))
}

/// Concrete inputs for one attempt of one property batch.
pub(super) struct Batch<'a> {
    pub(super) function_id: &'a str,
    pub(super) properties: Vec<(PropertyBinding, Value)>,
    pub(super) retain_feedback: bool,
    pub(super) after_write: Option<AfterWrite>,
    pub(super) gate: Option<&'a Rc<super::DeviceWriteGate>>,
    pub(super) operation: &'a Rc<super::CommandOperation>,
    pub(super) mark: &'a Rc<dyn Fn() -> Result<(), CommandError>>,
    /// Ownership and the exact error once the request is superseded.
    pub(super) current: &'a Rc<dyn Fn() -> Result<(), CommandError>>,
    /// An unsent property plan withdraws when its re-encode no longer matches.
    pub(super) frame_current: Option<&'a Rc<dyn Fn() -> bool>>,
    /// Inline logical settlement after shared receipts. The flag permits
    /// observations only while the originating credentials remain current.
    pub(super) on_receipt: Option<&'a Rc<ReceiptHandler>>,
}

/// Submit one exact property batch over the device's current path. The sender
/// owns route selection, the final transmission guard, send marking, feedback
/// registration and receipt settlement.
/// Callers own encoding, ownership closures and the logical request result.
pub(super) async fn submit_properties(
    context: &Rc<Context>,
    work: &Rc<DeviceWork>,
    sink: &Rc<LogicalSink>,
    batch: Batch<'_>,
) -> BatchAttempt {
    let Batch {
        function_id,
        properties,
        retain_feedback,
        after_write,
        gate,
        operation,
        mark,
        current,
        frame_current,
        on_receipt,
    } = batch;
    let did = work.key.id.clone();
    let gate = gate.map(|gate| (gate.clone(), gate.authority()));
    if let Err(error) = current() {
        return settled(Err(error), on_receipt);
    }
    if !alive(work, sink) {
        return settled(Err(CommandError::Cancelled), on_receipt);
    }
    if frame_current.is_some_and(|frame| !frame()) {
        return BatchAttempt::Withdrawn;
    }
    let Some(path) = context.control_path_for(&did, function_id) else {
        return settled(
            Err(CommandError::Unavailable("no usable control path".into())),
            on_receipt,
        );
    };
    match path {
        ControlPath::Local(handle) => {
            let slot = Rc::new(RefCell::new(None::<BatchReceipt>));
            let guard_work = work.clone();
            let guard_sink = sink.clone();
            let guard_context = context.clone();
            let guard_handle = handle.clone();
            let guard_did = did.clone();
            let guard_function_id = function_id.to_owned();
            let guard_properties = properties.clone();
            let guard_gate = gate.clone();
            let guard_operation = operation.clone();
            let guard_mark = mark.clone();
            let guard_current = current.clone();
            let guard_frame = frame_current.cloned();
            let result_slot = slot.clone();
            let result_context = context.clone();
            let result_handle = handle.clone();
            let result_work = work.clone();
            let result_gate = gate.clone();
            let result_properties = properties.clone();
            let result_id = function_id.to_owned();
            let result_current = current.clone();
            let result_operation = operation.clone();
            let result_on_receipt = on_receipt.cloned();
            let hooks = SendHooks::new(
                move || {
                    if guard_work.life.is_closed()
                        || guard_sink.life.is_closed()
                        || !guard_context.current_local(&guard_handle)
                        || guard_current().is_err()
                    {
                        SendDecision::Cancel
                    } else if guard_frame.as_ref().is_some_and(|frame| !frame()) {
                        SendDecision::Withdraw
                    } else if matches!(
                        guard_context.control_path_for(&guard_did, &guard_function_id),
                        Some(ControlPath::Local(selected)) if selected.same_connection(&guard_handle)
                    ) {
                        SendDecision::Send
                    } else {
                        SendDecision::Withdraw
                    }
                },
                move || {
                    // The synchronous guard proved the request current; a
                    // failed mark can only mean the frame was retired.
                    let _ = guard_mark();
                    guard_operation.submitted(PathKind::Local);
                    if retain_feedback && let Some((gate, authority)) = &guard_gate {
                        gate.register_feedback_for(*authority, &guard_properties);
                    }
                },
            );
            handle
                .set_properties_guarded(&did, &properties, hooks, move |outcome| {
                    if outcome.result == Err(CentralError::Withdrawn)
                        && outcome.stage == RequestStage::NotSent
                    {
                        return;
                    }
                    if let (Some(after_write), Some((gate, authority))) =
                        (after_write, &result_gate)
                        && outcome.stage != RequestStage::NotSent
                    {
                        after_write(
                            &result_context,
                            &result_work,
                            &result_id,
                            &result_properties,
                            gate,
                            *authority,
                        );
                    }
                    result_context.local_device_outcome(&result_handle, &result_work, &outcome);
                    let receipt = match outcome.result {
                        Ok(results) => {
                            let result = record_results(
                                &result_operation,
                                &results,
                                local_command_error,
                                CentralError::Protocol,
                            );
                            if let Some((gate, authority)) = &result_gate {
                                gate.finish_feedback_for(
                                    *authority,
                                    &result_properties,
                                    &results,
                                    retain_feedback,
                                );
                            }
                            for error in results.items.iter().filter_map(|item| item.as_ref().err())
                            {
                                result_context.local_device_outcome(
                                    &result_handle,
                                    &result_work,
                                    &crate::xiaomi::central::RequestOutcome::<()> {
                                        result: Err(error.clone()),
                                        stage: outcome.stage,
                                        timeout: outcome.timeout,
                                    },
                                );
                            }
                            BatchReceipt {
                                result,
                                maintenance: None,
                            }
                        }
                        Err(error) => {
                            if let Some((gate, _)) = &result_gate {
                                gate.cancel_feedback();
                            }
                            let result = if outcome.stage == RequestStage::NotSent {
                                // A cancelled not-sent request may already be
                                // superseded; keep its actual error.
                                result_current().err().unwrap_or_else(|| match error {
                                    CentralError::Cancelled => CommandError::Cancelled,
                                    _ => CommandError::SendFailed(error.to_string()),
                                })
                            } else {
                                let result = local_command_error(&error);
                                result_operation.receipts(vec![
                                    failed_receipt(&result, &error);
                                    result_properties.len()
                                ]);
                                result
                            };
                            BatchReceipt {
                                result: Err(result),
                                maintenance: None,
                            }
                        }
                    };
                    *result_slot.borrow_mut() =
                        Some(complete_receipt(receipt, result_on_receipt.as_ref(), true));
                })
                .await;
            match slot.borrow_mut().take() {
                Some(receipt) => BatchAttempt::Settled(receipt),
                None => BatchAttempt::Withdrawn,
            }
        }
        ControlPath::Direct(client) => {
            let guard = || {
                alive(work, sink)
                    && current().is_ok()
                    && frame_current.is_none_or(|frame| frame())
                    && matches!(context.control_path_for(&did, function_id), Some(ControlPath::Direct(selected)) if selected.same(&client))
            };
            let on_sent = || {
                let _ = mark();
                operation.submitted(PathKind::Direct);
                if retain_feedback && let Some((gate, authority)) = &gate {
                    gate.register_feedback_for(*authority, &properties);
                }
            };
            let result = if let Some(mapping) = context.legacy_mapping(&did) {
                match Box::pin(super::super::legacy_miio::set_property(
                    mapping,
                    &client,
                    &properties,
                    guard,
                    on_sent,
                ))
                .await
                {
                    Ok(results) => Ok(results),
                    Err(super::super::legacy_miio::WriteError::Mapping) => {
                        return settled(
                            Err(CommandError::SendFailed(
                                "invalid legacy miIO mapping input".into(),
                            )),
                            on_receipt,
                        );
                    }
                    Err(super::super::legacy_miio::WriteError::Request(error)) => Err(error),
                }
            } else {
                Box::pin(super::super::lan::set_properties(
                    &client,
                    &did,
                    &properties,
                    guard,
                    on_sent,
                ))
                .await
            };
            if matches!(&result, Err(error) if error.stage == SendStage::BeforeSend && error.failure == Failure::Withdrawn)
            {
                if let Err(error) = current() {
                    return settled(Err(error), on_receipt);
                }
                return if alive(work, sink) {
                    BatchAttempt::Withdrawn
                } else {
                    settled(Err(CommandError::Cancelled), on_receipt)
                };
            }
            let sent = !result
                .as_ref()
                .is_err_and(|error| error.stage == SendStage::BeforeSend);
            if sent && let (Some(after_write), Some((gate, authority))) = (after_write, &gate) {
                after_write(context, work, function_id, &properties, gate, *authority);
            }
            let attempt = match result {
                Ok(results) => {
                    let result = record_results(
                        operation,
                        &results,
                        direct_command_error,
                        "invalid direct response",
                    );
                    if let Some((gate, authority)) = &gate {
                        gate.finish_feedback_for(
                            *authority,
                            &properties,
                            &results,
                            retain_feedback,
                        );
                    }
                    let maintenance = if results.protocol_error {
                        context
                            .lan_business_failure(
                                &did,
                                &client,
                                &RequestError {
                                    stage: SendStage::Sent,
                                    failure: Failure::InvalidResponse,
                                },
                            )
                            .err()
                    } else {
                        None
                    };
                    BatchAttempt::Settled(BatchReceipt {
                        result,
                        maintenance,
                    })
                }
                Err(error) => {
                    if let Some((gate, _)) = &gate {
                        gate.cancel_feedback();
                    }
                    settle_direct_failure(
                        context,
                        &did,
                        &client,
                        &error,
                        operation,
                        properties.len(),
                    )
                }
            };
            complete_attempt(attempt, on_receipt, true)
        }
        ControlPath::Cloud(credentials) => {
            if !context.current_mijia(&credentials) {
                return settled(
                    Err(CommandError::Unavailable("Mijia session changed".into())),
                    on_receipt,
                );
            }
            if frame_current.is_some_and(|frame| !frame()) {
                return BatchAttempt::Withdrawn;
            }
            if let Err(error) = mark() {
                return settled(Err(error), on_receipt);
            }
            if retain_feedback && let Some((gate, authority)) = &gate {
                gate.register_feedback_for(*authority, &properties);
            }
            operation.submitted(PathKind::Cloud);
            let result = context
                .mijia
                .set_properties(&credentials.session, &did, &properties)
                .await;
            let still_current = context.current_mijia(&credentials);
            if still_current
                && let (Some(after_write), Some((gate, authority))) = (after_write, &gate)
            {
                after_write(context, work, function_id, &properties, gate, *authority);
            }
            if !still_current && let Some((gate, _)) = &gate {
                gate.cancel_feedback();
            }
            let receipt = match &result {
                Ok(results) => {
                    let result = record_results(
                        operation,
                        results,
                        cloud_command_error,
                        "invalid cloud response",
                    );
                    if still_current && let Some((gate, authority)) = &gate {
                        gate.finish_feedback_for(*authority, &properties, results, retain_feedback);
                    }
                    let current = still_current && alive(work, sink);
                    for error in results.items.iter().filter_map(|item| item.as_ref().err()) {
                        context.cloud_error(&credentials, current.then_some(did.as_str()), error);
                    }
                    BatchReceipt {
                        result,
                        maintenance: None,
                    }
                }
                Err(error) => {
                    let result = cloud_command_error(error);
                    operation.receipts(vec![failed_receipt(&result, error); properties.len()]);
                    if let Some((gate, _)) = &gate {
                        gate.cancel_feedback();
                    }
                    context.cloud_error(
                        &credentials,
                        alive(work, sink).then_some(did.as_str()),
                        error,
                    );
                    BatchReceipt {
                        result: Err(result),
                        maintenance: None,
                    }
                }
            };
            BatchAttempt::Settled(complete_receipt(receipt, on_receipt, still_current))
        }
    }
}
