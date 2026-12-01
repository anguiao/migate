use super::*;
use crate::matter::tests::support::assert_constraint_after_data_version;
use rs_matter::{
    dm::{AsyncHandler, InvokeReplyInstance, ReadReplyInstance},
    utils::storage::WriteBuf,
};

#[test]
fn dispatch_keeps_missing_cluster_and_stale_write_statuses_for_each_light_profile() {
    use crate::device::{LightProfile, TemperatureInterval};

    let interval = TemperatureInterval::new(2700, 6500).unwrap();
    for (profile, clusters) in [
        (LightProfile::OnOff, vec![6]),
        (LightProfile::Dimmable, vec![6, 8]),
        (LightProfile::ColorTemperature(interval), vec![6, 8, 0x300]),
        (LightProfile::ExtendedColor(interval), vec![6, 8, 0x300]),
    ] {
        setup!(@device support::light_with(profile), function, receiver, light, clock, ctx);
        let handler = super::super::Dispatch(&light);
        block_on(async {
            for cluster in [8, 0x300, 0xffff]
                .into_iter()
                .filter(|cluster| !clusters.contains(cluster))
            {
                let mut ctx = Context::new(ctx.base, cluster, 0);
                let mut out = [0; 128];
                let mut write = WriteBuf::new(&mut out);
                assert_eq!(
                    handler
                        .read(&ctx, ReadReplyInstance::new(&ctx.attribute, &mut write))
                        .await
                        .unwrap_err()
                        .code(),
                    ErrorCode::AttributeNotFound
                );
                ctx.data = TLVElement::new(&[0x04, 2]);
                assert_eq!(
                    handler.write(&ctx).await.unwrap_err().code(),
                    ErrorCode::UnsupportedAccess
                );
                ctx.command.cluster_id = cluster;
                ctx.command.cmd_id = 0;
                assert_eq!(
                    handler
                        .invoke(
                            &ctx,
                            InvokeReplyInstance::new(&ctx.command, WriteBuf::new(&mut out))
                        )
                        .await
                        .unwrap_err()
                        .code(),
                    ErrorCode::CommandNotFound
                );
            }
            for cluster in [8, 0x300]
                .into_iter()
                .filter(|cluster| clusters.contains(cluster))
            {
                let mut ctx = Context::new(ctx.base, cluster, 15);
                ctx.data = TLVElement::new(&[0x04, 2]);
                let version = if cluster == 8 {
                    light.report.level_version.get()
                } else {
                    light.report.color_version.get()
                };
                assert_constraint_after_data_version(&handler, &mut ctx, version).await;
            }
            assert!(poll_once(receiver.next_operation()).await.is_none());
        });
    }
}
