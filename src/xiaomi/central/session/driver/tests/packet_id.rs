use super::*;

#[test]
fn cancelled_and_expired_subscriptions_reserve_packet_ids_until_their_late_ack() {
    block_on(async {
        for case in ["cancelled", "expired", "unsubscribe"] {
            let (handle, mut driver, budget, written) = rig();
            let subscribe =
                handle.subscribe_property("target", PropertyBinding { siid: 2, piid: 1 }, |_| {});
            driver.drain_requests().unwrap();
            let mut old_id = *driver.subscriptions.keys().next().unwrap();
            write_ready(&mut driver, &budget, usize::MAX).await;
            assert!(written.get() > 0);
            let mut unsubscribe = None;
            if case == "cancelled" {
                handle.cancel_device("target").unwrap();
                driver.drain_cancellations();
                assert_eq!(subscribe.await, Err(CentralError::Cancelled));
            } else if case == "unsubscribe" {
                driver
                    .packet(
                        Packet::SubAck(SubAck::new(old_id, vec![SubscribeReasonCode::QoS2])),
                        &mut |_| {},
                    )
                    .unwrap();
                subscribe.await.unwrap();
                unsubscribe = Some(handle.unsubscribe_device("target"));
                driver.drain_cancellations();
                driver.drain_requests().unwrap();
                old_id = *driver.subscriptions.keys().next().unwrap();
                write_ready(&mut driver, &budget, usize::MAX).await;
            } else {
                drop(subscribe);
            }
            let old = driver.subscriptions.get_mut(&old_id).unwrap();
            old.deadline = Instant::now() - Duration::from_secs(1);
            if let Some(request) = &mut old.request {
                request.deadline = old.deadline;
            }
            driver.expire().unwrap();
            assert!(
                driver.subscriptions.contains_key(&old_id),
                "{case}: packet id released before acknowledgement"
            );
            assert!(driver.next_deadline() > Instant::now());
            if case == "expired" {
                handle.cancel_device("target").unwrap();
                driver.drain_cancellations();
                assert!(
                    driver.retired_topics["target"].contains(&NotificationBinding::Property(
                        PropertyBinding { siid: 2, piid: 1 }
                    ))
                );
            }
            if let Some(unsubscribe) = unsubscribe {
                assert_eq!(unsubscribe.await, Err(CentralError::Timeout));
            }
            // Force the allocator to revisit the old id without 65,535 requests.
            driver.pkid = old_id.wrapping_sub(1);
            let mut rejoined = Box::pin(handle.subscribe_property(
                "target",
                PropertyBinding { siid: 2, piid: 1 },
                |_| {},
            ));
            driver.drain_requests().unwrap();
            let new_id = *driver
                .subscriptions
                .keys()
                .find(|id| **id != old_id)
                .unwrap();
            assert_ne!(new_id, old_id);
            let late = if case == "unsubscribe" {
                let mut ack = UnsubAck::new(old_id);
                ack.reasons = vec![UnsubAckReason::Success];
                Packet::UnsubAck(ack)
            } else {
                Packet::SubAck(SubAck::new(old_id, vec![SubscribeReasonCode::QoS2]))
            };
            driver.packet(late, &mut |_| {}).unwrap();
            assert!(!driver.subscriptions.contains_key(&old_id));
            assert!(poll_once(rejoined.as_mut()).await.is_none());
            assert!(driver.notification_topics.is_empty());
            driver
                .packet(
                    Packet::SubAck(SubAck::new(new_id, vec![SubscribeReasonCode::QoS2])),
                    &mut |_| {},
                )
                .unwrap();
            rejoined.await.unwrap();
            assert_eq!(driver.notification_topics.len(), 1);
        }
    });
}

#[test]
fn refresh_timeout_keeps_the_ten_second_qos2_handshake_deadline() {
    block_on(async {
        let (handle, mut driver, budget, written) = rig();
        let before = Instant::now();
        let read = handle.read_property_value_with_timeout(
            "target",
            PropertyBinding { siid: 2, piid: 1 },
            Duration::from_secs(6),
            |outcome| assert_eq!(outcome.result, Err(CentralError::Timeout)),
        );
        driver.drain_requests().unwrap();
        let after = Instant::now();
        let (&pkid, publication) = driver.publications.iter().next().unwrap();
        assert!(publication.deadline >= before + Duration::from_secs(10));
        assert!(publication.deadline <= after + Duration::from_secs(10));
        let mid = publication.mid;
        write_ready(&mut driver, &budget, usize::MAX).await;
        assert!(written.get() > 0);
        let request = driver.pending.get_mut(&mid).unwrap();
        assert!(request.deadline >= before + Duration::from_secs(6));
        assert!(request.deadline <= after + Duration::from_secs(6));
        request.deadline = Instant::now() - Duration::from_secs(1);
        driver.expire().unwrap();
        let outcome = read.await;
        assert_eq!(outcome.result, Err(CentralError::Timeout));
        assert_eq!(outcome.stage, RequestStage::MayHaveBeenSent);
        assert_eq!(outcome.timeout, Some(RequestTimeout::Response));
        assert!(driver.publications.contains_key(&pkid));
        driver
            .packet(
                Packet::PubRec(mqttbytes::v5::PubRec::new(pkid)),
                &mut |_| {},
            )
            .unwrap();
        assert_eq!(
            driver.publications[&pkid].stage,
            PublicationStage::AwaitPubComp
        );
        assert!(driver.output[0].deadline >= before + Duration::from_secs(10));
        driver
            .packet(
                Packet::PubComp(mqttbytes::v5::PubComp::new(pkid)),
                &mut |_| {},
            )
            .unwrap();
        assert!(driver.publications.is_empty());
    });
}
