use super::*;

#[test]
fn curtain_dispatches_commands_and_waits_for_receipts() {
    setup!(device, receiver, handler, ctx);
    device.set_availability(Availability::Available);
    block_on(async {
        for (id, bytes, target) in [
            (0, &[0x15, 0x18][..], 100.0),
            (1, &[0x15, 0x18][..], 0.0),
            (5, &[0x15, 0x25, 0, 0x89, 0x13, 0x18][..], 49.99),
            (5, &[0x15, 0x25, 0, 0, 0, 0x18][..], 100.0),
            (5, &[0x15, 0x25, 0, 0x10, 0x27, 0x18][..], 0.0),
        ] {
            ctx.command.cmd_id = id;
            ctx.data = TLVElement::new(bytes);
            let mut out = [0; 128];
            let mut invoke = pin!(handler.invoke(
                &ctx,
                InvokeReplyInstance::new(&ctx.command, WriteBuf::new(&mut out))
            ));
            assert!(poll_once(invoke.as_mut()).await.is_none());
            let request = next_curtain(&mut receiver).await;
            assert_eq!(request.command, CurtainCommand::Target(target));
            request.mark_sent().unwrap();
            request.accept().unwrap();
            invoke.await.unwrap();
        }
        ctx.command.cmd_id = 2;
        ctx.data = TLVElement::new(&[0x15, 0x18]);
        for (failure, expected) in [
            (CommandError::UnknownState, ErrorCode::InvalidInState),
            (CommandError::Constraint, ErrorCode::ConstraintError),
            (CommandError::Timeout, ErrorCode::RxTimeout),
        ] {
            let mut out = [0; 128];
            assert_receipt_error(
                handler.invoke(
                    &ctx,
                    InvokeReplyInstance::new(&ctx.command, WriteBuf::new(&mut out)),
                ),
                async {
                    let request = next_curtain(&mut receiver).await;
                    assert_eq!(request.command, CurtainCommand::Stop);
                    request.mark_sent().unwrap();
                    request.reject(failure);
                },
                expected,
            )
            .await;
        }
        assert!(poll_once(receiver.next_operation()).await.is_none());
        for bytes in [&[][..], &[0x15], &[0x09], &[0x15, 0x24]] {
            ctx.data = TLVElement::new(bytes);
            assert_eq!(
                handler
                    .invoke(
                        &ctx,
                        InvokeReplyInstance::new(&ctx.command, WriteBuf::new(&mut [0; 128]))
                    )
                    .await
                    .unwrap_err()
                    .code(),
                ErrorCode::InvalidCommand
            );
        }
        ctx.command.cmd_id = 5;
        for (bytes, expected) in [
            (
                &[0x15, 0x25, 0, 0x11, 0x27, 0x18][..],
                ErrorCode::ConstraintError,
            ),
            (&[0x15, 0x18], ErrorCode::InvalidCommand),
        ] {
            ctx.data = TLVElement::new(bytes);
            assert_eq!(
                handler
                    .invoke(
                        &ctx,
                        InvokeReplyInstance::new(&ctx.command, WriteBuf::new(&mut [0; 128]))
                    )
                    .await
                    .unwrap_err()
                    .code(),
                expected
            );
        }
        assert!(poll_once(receiver.next_operation()).await.is_none());
    });
}
